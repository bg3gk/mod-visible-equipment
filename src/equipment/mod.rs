//! Live attachment ownership. ECS entities are looked up anew on each phase.
//! The provider owns socket restoration and model identities.
#![forbid(unsafe_code)]
mod back;
mod belt;
mod effects;
mod fit;
mod inventory;
mod models;
use ve_fit::motion;
pub(crate) mod previews;
mod profiles;
mod rules;
pub(crate) use rules::{BELT_SCHEMA, resolved};
mod unarmed;
use crate::{
    engine::{Handle, Transform, World, actor, props, valid, weapons},
    geometry::{Geometry, Recipient},
    runtime::Live,
    ui,
    visibility::evaluate_scene,
};
pub use profiles::natural;
#[cfg(test)]
use std::time::Duration;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

/// Shared input for fitting the weapons and belt of one displayed actor.
/// References are borrowed for this callback only.
#[derive(Clone, Copy)]
struct FitContext<'a> {
    gear: weapons::Loadout<'a>,
    subject: &'a crate::runtime::Subject,
    budget: &'a fit::Budget,
}

#[derive(Default)]
pub struct State {
    pub(crate) geometry: Geometry,
    pub(crate) scene: crate::occlusion::Scene,
    cache: fit::Surfaces,
    bags: inventory::Bags,
    effects: effects::Effects,
    retiring: weapons::Retirements,
    actors: HashMap<Handle, Actor>,
    parts: Vec<Recipient>,
    previous: Option<Instant>,
    fits: Fits,
    poses: u64,
    belt_reports: belt::Reports,
}

#[derive(Default)]
struct Fits {
    published: u64,
    revoked: u64,
    belt: belt::Measurements,
    initial: u64,
    recovered: u64,
    late: u64,
    unchanged: u64,
    peak_us: u128,
}
impl Fits {
    fn publish(
        &mut self,
        requested: WeaponFit,
        installed: u64,
        observed: u64,
    ) -> Option<WeaponFit> {
        if requested.current(observed) {
            self.published += 1;
            Some(WeaponFit {
                gear: installed,
                ..requested
            })
        } else {
            self.revoked += 1;
            None
        }
    }
    /// Count one actor pass even if both weapons and belt changed. A new
    /// recovery budget cannot turn a delayed result into an initial fit.
    fn finish(&mut self, batch: &Batch, changed: bool, now: Instant) {
        let active = batch.recovery.unwrap_or(batch.budget);
        self.peak_us = self
            .peak_us
            .max(now.duration_since(active.start).as_micros());
        if now > active.deadline {
            self.late += 1;
        } else if !changed {
            self.unchanged += 1;
        } else if batch.recovery.is_some() {
            self.recovered += 1;
        } else {
            self.initial += 1;
        }
    }
}
#[derive(Default)]
struct Actor {
    owner: Handle,
    identity: Option<actor::Identity>,
    last: u64,
    seen: bool,
    batch: Option<Batch>,
    waiting_for_fields: bool,
    anchors: fit::AnchorIndices,
    stamp: Option<WeaponFit>,
    bindings: models::Bindings,
    belt: belt::Belt,
    shield: unarmed::Shield,
}
/// A service reload can interleave the corrections for different slots.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct WeaponFit {
    contributors: u64,
    gear: u64,
    meshes: u64,
}
impl WeaponFit {
    fn current(self, observed: u64) -> bool {
        self.contributors == observed
    }
}
/// Only real changes to the body, gear or the resolved belt resources
/// create a new batch. Each observed delivery or available queue can start
/// one refinement. Expiry by itself cannot start work.
struct Batch {
    gear: u64,
    belt: u64,
    budget: fit::Budget,
    recovery: Option<fit::Budget>,
    attempts: usize,
    observed: Option<u64>,
    late_completion: u64,
    deferred: bool,
}
impl Batch {
    fn observe(slot: &mut Option<Self>, gear: u64, belt: u64, now: Instant) -> bool {
        if slot
            .as_ref()
            .is_some_and(|b| b.gear == gear && b.belt == belt)
        {
            return false;
        }
        *slot = Some(Self {
            gear,
            belt,
            budget: fit::Budget::begin(now),
            recovery: None,
            attempts: 0,
            observed: None,
            late_completion: 0,
            deferred: false,
        });
        true
    }
    fn pass(&mut self, now: Instant, progress: u64, shared: bool) -> Option<fit::Budget> {
        let resumed = shared && self.deferred;
        if !resumed && self.observed.is_some_and(|seen| seen >= progress) {
            return None;
        }
        let current = self.recovery.unwrap_or(self.budget);
        let budget = if current.available_at(now) {
            current
        } else {
            if now < current.deadline || progress == 0 && !resumed {
                return None;
            }
            self.recover(now)?
        };
        // Private props can use a publication before the shared socket
        // writer regains authority. Preserve a single wake-up for that writer.
        self.observed = Some(progress.max(self.observed.unwrap_or(0)));
        self.deferred = !shared;
        Some(budget)
    }
    fn recover(&mut self, now: Instant) -> Option<fit::Budget> {
        if self.attempts >= 3 {
            return None;
        }
        let next = fit::Budget::begin(now);
        self.recovery = Some(next);
        self.attempts += 1;
        Some(next)
    }
    // A late transfer can belong to a request from before a change of gear.
    // Its one new capture must not inherit the tail of an unrelated pass.
    // Charge the existing recovery allowance once for all such requests,
    // including notices observed while rechecking the installed sockets.
    fn readbacks(&mut self, start: Instant, now: Instant, late: u64) -> fit::Budget {
        let current = self.recovery.unwrap_or(self.budget);
        if late <= self.late_completion {
            return current;
        }
        self.late_completion = late;
        if current.start >= start {
            return current;
        }
        self.recover(now).unwrap_or(current)
    }
}
impl Actor {
    fn prepare_weapons(&mut self, permitted: bool, shared: bool, key: u64) -> bool {
        let missing = permitted && self.stamp.is_none_or(|s| s.gear != key);
        if self.waiting_for_fields && shared && missing {
            // The changed loadout could not start its fit in the previous
            // callback. Give that fit its first budget once it can run.
            self.batch = None;
        }
        self.waiting_for_fields = missing && !shared;
        permitted && shared
    }

    fn release(
        &mut self,
        w: World,
        live: &Live,
        ui: &mut ui::State,
        fx: &mut effects::Effects,
        retiring: &mut weapons::Retirements,
    ) {
        self.bindings.restore(w, live);
        self.stamp = None;
        self.batch = None;
        self.belt.clear(w, ui, fx);
        self.shield.clear(w, ui, retiring);
    }
}
impl Drop for State {
    fn drop(&mut self) {
        props::reset();
    }
}
impl State {
    /// Transfer a back piece between two poses of the same rig. The preview
    /// often stands upright while its owner crouches in the world.
    pub(crate) fn preview_pose(
        &self,
        owner: Handle,
        preview: weapons::Preview<'_>,
    ) -> Option<Transform> {
        let actor = self.actors.get(&owner)?;
        actor
            .stamp
            .filter(|fit| fit.current(crate::api::revision()))?;
        let frame = actor.bindings.plane(preview)?;
        preview.transfer(|pose| frame.pose(pose))
    }
    pub fn arrange(
        &mut self,
        w: World,
        live: &Live,
        ui: &mut ui::State,
        mut shield: impl FnMut(
            Handle,
            &crate::runtime::Subject,
            weapons::ShieldSlot,
        ) -> Option<crate::visibility::Decision>,
    ) {
        self.geometry.pump();
        self.bags.tick(w, live);
        self.effects.collect(w, live);
        self.retiring.collect(w, live);
        // Use the same service snapshot for both fingerprints and for all
        // corrections within this pass. Revalidate before publishing a fit.
        let contributors = crate::api::revision();
        let shared = w.shared_edits();
        #[cfg(feature = "fx-trace")]
        let mut paired = None;
        for (&h, s) in &live.subjects {
            if !s.current(live.frame) || s.natural || props::owned(h) {
                continue;
            }
            let Some(wearer) = actor::Wearer::displayed(&w, live, h) else {
                continue;
            };
            if natural(wearer.profile())
                || matches!(
                    s.scene.view,
                    crate::visibility::View::Timeline | crate::visibility::View::Direct
                ) && !ui.has_role(s.scene.view, wearer.identity())
            {
                continue;
            }
            let a = self.actors.entry(h).or_default();
            let loadout = weapons::Loadout::new(w, live, wearer.identity(), contributors);
            if a.identity != Some(wearer.identity()) {
                if a.identity.is_some() {
                    a.release(w, live, ui, &mut self.effects, &mut self.retiring);
                    self.belt_reports.observe(&mut a.belt, live, h, a.owner);
                }
                *a = Actor {
                    owner: s.owner,
                    identity: Some(wearer.identity()),
                    ..Actor::default()
                };
            }
            a.last = live.frame;
            a.seen = true;
            let policy = evaluate_scene(&s.scene);
            a.shield.update(loadout, ui, s, &mut self.retiring, |slot| {
                shield(h, s, slot)
            });
            let items = if s.belt
                && (policy.permits_belt || policy.prepare_hidden)
                && valid(s.owner)
                && live
                    .types
                    .belt_views(w, h, s.owner, s.scene.view)
                    .contains(&true)
            {
                self.bags.items(w, live, s)
            } else {
                &[]
            };
            let slots = std::array::from_fn(|i| items.get(i));
            let start = Instant::now();
            let belt = a
                .belt
                .prepare(loadout, ui, &mut self.effects, s, &mut self.geometry, slots);
            #[cfg(feature = "fx-trace")]
            if s.scene.view == crate::visibility::View::Direct && live.frame.is_multiple_of(30) {
                crate::log(format!(
                    "Direct frame={} actor={h:x} motion={} items={} key={belt:x} policy={policy:?}",
                    live.frame,
                    s.scene.ambient_motion,
                    items.len()
                ));
            }
            let gear = loadout.wardrobe();
            if !gear || !policy.permits_weapons {
                a.bindings.restore(w, live);
                a.stamp = None;
            }
            let Some(key) = loadout.fingerprint(ui, &mut self.parts, &mut self.geometry) else {
                a.release(w, live, ui, &mut self.effects, &mut self.retiring);
                self.belt_reports.observe(&mut a.belt, live, h, a.owner);
                continue;
            };
            let weapons = a.prepare_weapons(gear && policy.permits_weapons, shared, key);
            Batch::observe(&mut a.batch, key, belt, start);
            let Some(batch) = a.batch.as_mut() else {
                continue;
            };
            let progress = self.geometry.progress(loadout.actor);
            let Some(budget) = batch.pass(
                Instant::now(),
                progress,
                shared || !gear || !policy.permits_weapons,
            ) else {
                continue;
            };
            if !budget.available() {
                continue;
            }
            // A recycled pointer or a mesh on a different part must not
            // identify a solution. Successful tickets have unique serials.
            let mut ready = DefaultHasher::new();
            for &part in &self.parts {
                if let Some(serial) = part.generation(w, &self.geometry) {
                    (part, serial).hash(&mut ready)
                }
            }
            let ready = ready.finish();
            let context = FitContext {
                gear: loadout,
                subject: s,
                budget: &budget,
            };
            let mut body = None;
            #[cfg(feature = "fx-trace")]
            let mut check = None;
            let requested = WeaponFit {
                contributors,
                gear: key,
                meshes: ready,
            };
            let mut installed_weapon = false;
            if weapons && a.stamp != Some(requested) {
                let b = fit::Body::read(loadout, &self.geometry, &mut self.cache, &budget);
                let trace = a.bindings.layout(
                    context,
                    ui,
                    &b,
                    &self.geometry,
                    a.stamp
                        .is_some_and(|old| old.current(contributors) && old.gear == key),
                );
                body = Some(b);
                // Installing our sockets changes two name fields on
                // each attachment. Save the post-commit identity.
                let Some(installed) = loadout.fingerprint(ui, &mut self.parts, &mut self.geometry)
                else {
                    self.fits.revoked += 1;
                    a.release(w, live, ui, &mut self.effects, &mut self.retiring);
                    trace.finish(false);
                    self.belt_reports.observe(&mut a.belt, live, h, a.owner);
                    continue;
                };
                a.stamp = self
                    .fits
                    .publish(requested, installed, crate::api::revision());
                let Some(stamp) = a.stamp else {
                    // The belt belongs to this same service revision. Do
                    // not issue dependent work under the withdrawn layout.
                    a.bindings.restore(w, live);
                    trace.finish(false);
                    continue;
                };
                batch.gear = stamp.gear;
                installed_weapon = a.bindings.has_weapon();
                #[cfg(feature = "fx-trace")]
                let trace = {
                    let mut trace = trace;
                    if paired.is_none() {
                        check = trace.paired.take();
                    }
                    trace
                };
                trace.finish(true);
            }
            // The dummy's drawable can change before its mesh is ready.
            // Re-measure coarse bounds even when both generations are None.
            let pose_stamp = belt::Fit {
                gear: batch.gear,
                belt: batch.belt,
                meshes: ready,
                attempt: batch.attempts,
                contributors,
            };
            let fitted = a.belt.fit(
                context,
                pose_stamp,
                &self.geometry,
                &mut self.cache,
                &mut body,
            );
            self.fits.belt.mounts += fitted.mounts;
            self.fits.belt.contacts += fitted.contacts;
            if let Some(b) = body.as_ref() {
                a.anchors = b.anchor_indices();
                self.fits.finish(
                    batch,
                    installed_weapon || fitted.mounts != 0,
                    Instant::now(),
                );
            }
            // Commit the bounded coarse solution first. Even a slow initial
            // graphics-driver allocation cannot leave an empty equipment set.
            let budget = batch.readbacks(
                start,
                Instant::now(),
                self.geometry.late_completion(loadout.actor),
            );
            let mut anchors = None;
            let verify = a.belt.needs_refinement() || a.bindings.needs_refinement();
            for &part in &self.parts {
                if !budget.available() {
                    break;
                }
                if part.needs_request(&self.geometry, budget.deadline, verify) {
                    let Some(sampled) = *anchors.get_or_insert_with(|| {
                        loadout.wearer().map(|current| a.anchors.sample(current))
                    }) else {
                        break;
                    };
                    part.request(w, &mut self.geometry, budget.deadline, sampled, verify);
                }
            }
            a.belt.request_meshes(w, &mut self.geometry, &budget);
            #[cfg(feature = "fx-trace")]
            if let Some(check) = check {
                paired = Some((check, body, *context.budget));
            }
        }
        self.actors.retain(|&h, a| {
            if std::mem::take(&mut a.seen) {
                return true;
            }
            a.release(w, live, ui, &mut self.effects, &mut self.retiring);
            self.belt_reports.observe(&mut a.belt, live, h, a.owner);
            false
        });
        if live.frame.is_multiple_of(360) || matches!(live.frame, 1 | 30 | 120) {
            let f = &self.fits;
            crate::log(format!(
                "Equipment frame={} fits={} belt_fits={} pose samples={} max_fit_us={} late={} initial={} recovered={} unchanged={} revoked={} belt_contacts={}",
                live.frame,
                f.published,
                f.belt.mounts,
                self.poses,
                f.peak_us,
                f.late,
                f.initial,
                f.recovered,
                f.unchanged,
                f.revoked,
                f.belt.contacts
            ))
        }
        // All actors have finished their ordinary work. The comparison owns
        // only this pass's samples and cannot spend a later recovery window.
        #[cfg(feature = "fx-trace")]
        if let Some((check, body, budget)) = paired {
            check.report(body.as_ref(), budget);
        }
    }
    pub fn animate(&mut self, w: World, live: &Live, ui: &mut ui::State) {
        let now = Instant::now();
        let dt = self
            .previous
            .replace(now)
            .map_or(0., |then| now.duration_since(then).as_secs_f32());
        self.scene.begin();
        let contributors = crate::api::revision();
        let shared = w.shared_edits();
        for (&h, a) in &mut self.actors {
            let Some(wearer) =
                actor::Wearer::displayed(&w, live, h).filter(|w| Some(w.identity()) == a.identity)
            else {
                a.release(w, live, ui, &mut self.effects, &mut self.retiring);
                self.belt_reports.observe(&mut a.belt, live, h, a.owner);
                continue;
            };
            if a.last != live.frame {
                // A new visibility result has no corresponding equipment pass yet.
                continue;
            }
            let gear = weapons::Loadout::new(w, live, wearer.identity(), contributors);
            let revoked = a.stamp.is_some_and(|fit| !fit.current(contributors));
            if revoked {
                a.bindings.restore(w, live);
                a.stamp = None;
            }
            self.scene.begin_actor(
                a.stamp.map(|fit| (fit.gear, fit.meshes)),
                live.subjects.get(&h),
                live.frame,
            );
            if shared && !revoked {
                self.poses += a.bindings.animate(gear, wearer, dt, &mut self.scene) as u64;
            }
            a.shield.animate(gear, ui, dt, &mut self.retiring);
            a.belt
                .animate(w, live, ui, (h, gear), dt, &mut self.effects);
            self.belt_reports.observe(&mut a.belt, live, h, a.owner);
        }
        self.scene.finish();
    }
    #[cfg(feature = "fx-trace")]
    pub(crate) fn trace_phase(&mut self, world: u64, owner: Handle, actor: Handle) -> (usize, u8) {
        self.actors
            .get_mut(&actor)
            .filter(|a| a.owner == owner)
            .map_or((0, 0), |a| a.belt.snapshot(world, owner, actor))
    }
    pub fn reconcile_cinematic_belts(&mut self, w: World, live: &Live, ui: &mut ui::State) {
        for (&h, a) in &mut self.actors {
            a.belt.reconcile(
                w,
                ui,
                &mut self.effects,
                live.subjects.get(&h).filter(|s| s.owner == a.owner),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unavailable_phase_only_postpones_a_missing_fit() {
        let mut a = Actor::default();
        let now = Instant::now();
        Batch::observe(&mut a.batch, 101, 2, now - Duration::from_secs(2));
        for _ in 0..3 {
            assert!(!a.prepare_weapons(true, false, 101));
            assert!(a.batch.as_ref().unwrap().budget.deadline < now);
        }
        assert!(a.prepare_weapons(true, true, 101));
        assert!(Batch::observe(&mut a.batch, 101, 2, now));
        assert!(a.prepare_weapons(true, true, 101));
        assert!(!Batch::observe(&mut a.batch, 101, 2, now));
        a.stamp = Some(WeaponFit {
            contributors: 4,
            gear: 101,
            meshes: 9,
        });
        assert!(!a.prepare_weapons(true, false, 101));
        assert!(a.prepare_weapons(true, true, 101));
        assert!(!Batch::observe(&mut a.batch, 101, 2, now));
    }

    #[test]
    fn a_reload_during_install_cannot_authorize_the_previous_corrections() {
        let requested = WeaponFit {
            contributors: 4,
            gear: 81,
            meshes: 7,
        };
        // Only our private socket names can change in a successful commit.
        let mut counts = Fits::default();
        let applied = counts.publish(requested, 82, 4).unwrap();
        assert_eq!(applied.gear, 82);
        assert_eq!(applied.meshes, 7);
        assert!(applied.current(4));
        assert!(!applied.current(5));
        assert!(counts.publish(requested, 82, 5).is_none());
        assert_eq!((counts.published, counts.revoked), (1, 1));
        assert_ne!(
            applied,
            WeaponFit {
                contributors: 5,
                ..applied
            }
        );
        assert_ne!(
            applied,
            WeaponFit {
                meshes: 8,
                ..applied
            }
        );
    }
    #[test]
    fn a_late_delivery_never_counts_as_an_initial_fit() {
        let now = Instant::now();
        let mut job = None;
        Batch::observe(&mut job, 1, 2, now);
        let mut job = job.unwrap();
        let mut counts = Fits::default();
        let first = job.pass(now, 0, true).unwrap();
        counts.finish(&job, true, first.deadline);
        counts.finish(&job, false, first.deadline);
        counts.finish(&job, true, first.deadline + Duration::from_nanos(1));
        let resumed = job
            .pass(first.deadline + Duration::from_secs(2), 1, true)
            .unwrap();
        counts.finish(&job, true, resumed.start + Duration::from_millis(15));
        assert_eq!(
            (
                counts.initial,
                counts.recovered,
                counts.late,
                counts.unchanged
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(counts.peak_us, 300_000);
        counts.finish(&job, true, resumed.deadline + Duration::from_millis(3));
        assert_eq!(counts.peak_us, 303_000);
        assert_eq!(counts.late, 2);
        assert_eq!(counts.recovered, 1);
    }

    #[test]
    fn an_unavailable_socket_writer_receives_only_one_wake_up_per_publication() {
        let mut batch = None;
        let now = Instant::now();
        Batch::observe(&mut batch, 1, 2, now);
        let mut batch = batch.unwrap();
        assert!(batch.pass(now, 1, true).is_some());
        assert!(batch.pass(now, 2, false).is_some());
        for _ in 0..360 {
            assert!(batch.pass(now, 2, false).is_none());
        }
        assert!(batch.pass(now, 2, true).is_some());
        assert!(batch.pass(now, 2, true).is_none());
        assert!(batch.pass(now, 2, false).is_none());
        assert!(batch.pass(now, 2, true).is_none());
    }

    #[test]
    fn only_new_publications_allow_bounded_recovery() {
        let mut job = None;
        let t = Instant::now();
        Batch::observe(&mut job, 1, 2, t);
        let job = job.as_mut().unwrap();
        let first = job.budget.deadline;
        assert_eq!(job.pass(t, 0, true).unwrap().deadline, first);
        assert!(job.pass(t, 0, true).is_none());
        assert_eq!(job.pass(t, 1, true).unwrap().deadline, first);
        // The commit reserve does not consume a delivery.
        assert!(
            job.pass(first - Duration::from_millis(2), 2, true)
                .is_none()
        );
        let mut end = first;
        for notice in 2..=4 {
            let begin = end + Duration::from_secs(120);
            assert!(job.pass(begin, notice - 1, true).is_none());
            assert!(job.pass(begin, 0, true).is_none());
            let pass = job.pass(begin, notice, true).unwrap();
            assert_eq!(pass.deadline - begin, Duration::from_millis(300));
            assert!(job.pass(begin, notice, true).is_none());
            assert_eq!(job.budget.deadline, first);
            end = pass.deadline;
        }
        assert!(job.pass(end, 5, true).is_none());
    }
    #[test]
    fn a_late_capture_after_a_gear_change_uses_one_of_the_three_recoveries() {
        let origin = Instant::now();
        let at = |ms| origin + Duration::from_millis(ms);
        let mut job = None;
        Batch::observe(&mut job, 1, 2, origin);
        let old = job.as_mut().unwrap().pass(origin, 0, true).unwrap();
        Batch::observe(&mut job, 3, 2, at(230));
        let job = job.as_mut().unwrap();
        let current = job.pass(at(230), 1, true).unwrap();
        assert_eq!(current.deadline, at(530));
        assert_eq!(job.readbacks(at(230), at(250), 0).deadline, at(530));
        assert!(job.pass(at(380), 2, true).is_some());
        assert_eq!(job.readbacks(at(380), at(390), 0).deadline, at(530));
        let capture = job.readbacks(at(380), at(450), 2);
        assert_eq!(capture.deadline, at(750));
        assert_eq!(old.deadline, at(300));
        assert_eq!(job.budget.deadline, at(530));
        assert!(!current.available_at(at(590)));
        assert!(capture.available_at(at(590)));
        assert!(job.pass(at(590), 2, true).is_none());
        assert_eq!(job.pass(at(590), 3, true).unwrap().deadline, at(750));
        assert_eq!(job.readbacks(at(590), at(600), 2).deadline, at(750));
        assert_eq!(job.attempts, 1);
        // A pass already opened by the same notification counts only once.
        assert_eq!(job.pass(at(800), 4, true).unwrap().deadline, at(1100));
        assert_eq!(job.readbacks(at(795), at(820), 4).deadline, at(1100));
        assert_eq!(job.attempts, 2);
        assert_eq!(job.pass(at(900), 5, true).unwrap().deadline, at(1100));
        assert_eq!(job.readbacks(at(890), at(910), 5).deadline, at(1210));
        assert_eq!(job.readbacks(at(950), at(990), 6).deadline, at(1210));
        assert_eq!(job.attempts, 3);
        assert!(job.pass(at(1210), 7, true).is_none());
    }
    #[test]
    fn asynchronous_refinement_never_extends_deadline() {
        let mut job = None;
        let t = Instant::now() - Duration::from_secs(2);
        assert!(Batch::observe(&mut job, 101, 12, t));
        // Simulate post-install socket names and the next 360 observations.
        job.as_mut().unwrap().gear = 102;
        for offset in 1..=360 {
            assert!(!Batch::observe(
                &mut job,
                102,
                12,
                t + Duration::from_millis(offset)
            ));
        }
        let clock = job.as_ref().unwrap().budget;
        assert_eq!(clock.deadline - t, Duration::from_millis(300));
        assert!(!clock.available());
        assert!(Batch::observe(&mut job, 102, 13, Instant::now()));
        assert!(job.as_ref().unwrap().budget.available());
    }
}
