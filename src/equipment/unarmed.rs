//! Without a wardrobe there is no consumer for the off-hand visibility
//! row. Display one private prop until BG3 supplies a real equipment model.
use super::motion::Swing;
use crate::{
    engine::{
        Pose, Transform, World,
        weapons::{Loadout, Retirements, ShieldId, ShieldLease, ShieldSlot, ShieldSource},
    },
    runtime::Subject,
    ui,
    visibility::{Choice, Decision, View, evaluate_scene},
};
use glam::Vec3;

#[derive(Default)]
pub(super) struct Shield {
    copy: Option<ShieldLease>,
    authorized: Option<ShieldSource>,
    fitted: Option<Fit>,
    failed: Option<(ShieldSource, u64, u64)>,
}
struct Fit {
    id: ShieldId,
    revision: u64,
    bone: i32,
    source: Pose,
    mount: Pose,
    scale: f32,
    motion: Swing,
}
impl Shield {
    fn revoke(&mut self) -> Option<ShieldLease> {
        std::mem::take(self).copy
    }
    pub fn clear(&mut self, w: World, ui: &mut ui::State, retiring: &mut Retirements) {
        if let Some(copy) = self.revoke() {
            retiring.release(w, ui, copy)
        }
    }
    fn reusable(&self, source: ShieldSource, id: ShieldId, revision: u64) -> bool {
        self.authorized == Some(source)
            && self
                .fitted
                .as_ref()
                .is_some_and(|fit| fit.id == id && fit.revision == revision)
    }
    pub fn update(
        &mut self,
        gear: Loadout<'_>,
        ui: &mut ui::State,
        s: &Subject,
        retiring: &mut Retirements,
        resolve: impl FnOnce(ShieldSlot) -> Option<Decision>,
    ) {
        let eligible =
            s.scene.view == View::World && !s.natural && evaluate_scene(&s.scene).permits_weapons;
        let Some(source) = eligible.then(|| gear.shield()).flatten() else {
            self.clear(gear.world(), ui, retiring);
            return;
        };
        if self
            .copy
            .as_ref()
            .is_some_and(|copy| !copy.follows(gear, source))
        {
            self.clear(gear.world(), ui, retiring)
        }
        let slot = || {
            let child = self
                .copy
                .as_ref()
                .and_then(|lease| lease.sample(gear))
                .filter(|sample| sample.attached)
                .map(|sample| sample.id);
            source.slot(child, self.authorized)
        };
        let before = slot();
        let Some(decision) = before.and_then(resolve) else {
            self.clear(gear.world(), ui, retiring);
            return;
        };
        // Arbitration may outlive the current actor, draw publication or
        // table. Never allocate a private copy from a displaced request.
        if decision.refreshed
            && (gear.shield() != Some(source)
                || slot() != before
                || crate::api::revision() != gear.contributors)
        {
            self.clear(gear.world(), ui, retiring);
            decision.confirm(|_| (0, 0));
            return;
        }
        if decision.choices[1] == Choice::Show {
            self.fit(gear, source, s);
            // Allocation and placement handlers can also replace the source.
            if gear.shield() != Some(source) || crate::api::revision() != gear.contributors {
                self.clear(gear.world(), ui, retiring);
                decision.confirm(|_| (0, 0));
                return;
            }
        } else {
            self.clear(gear.world(), ui, retiring);
        }
        self.authorized = Some(source);
        // Creation and removal are deferred. Only a published attachment
        // can confirm presence. A request or pending removal proves neither.
        decision.confirm(|_| {
            let attached = self
                .copy
                .as_ref()
                .and_then(|lease| lease.sample(gear))
                .is_some_and(|sample| sample.attached);
            (0, if attached { 2 } else { 0 })
        });
    }
    fn fit(&mut self, gear: Loadout<'_>, source: ShieldSource, s: &Subject) {
        if self.copy.is_none() {
            // Reconsider an allocation failure when its source, wardrobe
            // or settings change. A pending load already has its own lease.
            let request = (source, gear.revision(), gear.contributors);
            if self.failed == Some(request) {
                return;
            }
            self.copy = ShieldLease::create(gear, source);
            self.failed = self.copy.is_none().then_some(request);
        }
        let Some(copy) = self.copy.as_ref() else {
            return;
        };
        let Some(sample) = copy.sample(gear) else {
            self.fitted = None;
            return;
        };
        let revision = gear.contributors;
        if self.reusable(source, sample.id, revision) {
            return;
        }
        self.fitted = None;
        let Some(anchor) = copy.anchor(gear, sample.id) else {
            return;
        };
        let mut mount = Pose::default();
        let mut scale = 1.;
        anchor
            .target
            .modify(&s.uuid, 1, anchor.bone, &mut mount, &mut scale);
        self.fitted = Some(Fit {
            id: sample.id,
            revision,
            bone: anchor.bone,
            source: anchor.pose,
            mount,
            scale,
            motion: Swing::default(),
        });
    }
    pub fn animate(
        &mut self,
        gear: Loadout<'_>,
        ui: &mut ui::State,
        dt: f32,
        retiring: &mut Retirements,
    ) {
        let Some(copy) = &self.copy else { return };
        let Some(source) = gear
            .shield()
            .filter(|&source| self.authorized == Some(source) && copy.follows(gear, source))
        else {
            self.clear(gear.world(), ui, retiring);
            return;
        };
        let Some(fit) = &mut self.fitted else { return };
        if gear.contributors != fit.revision {
            self.fitted = None;
            return;
        };
        let Some(sample) = copy.follow(gear, fit.id, fit.bone) else {
            self.fitted = None;
            return;
        };
        let Some(parent) = sample.parent else { return };
        let pivot = parent.compose(Pose {
            position: fit.mount.position * sample.scale,
            rotation: fit.mount.rotation,
        });
        let scale = fit.scale * sample.scale;
        let lever = pivot.rotation
            * fit.source.rotation.conjugate()
            * (sample.centre - fit.source.position);
        let lag = if gear.motion() {
            fit.motion
                .weapon(pivot, lever, -sample.front, dt, true, false)
        } else {
            glam::Quat::IDENTITY
        };
        let q = (pivot.rotation * lag * fit.source.rotation.conjugate()).normalize();
        let position = pivot.position - q * (fit.source.position * scale);
        if !copy.place(
            gear,
            ui,
            fit.id,
            source,
            Transform {
                position,
                q,
                scale: Vec3::splat(scale),
            },
        ) {
            self.clear(gear.world(), ui, retiring);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::DrawState;

    #[test]
    fn a_displaced_shield_loses_its_fit_and_requires_new_arbitration() {
        let draw = DrawState::character(0);
        let source = ShieldSource::fixture(draw, false);
        let id = ShieldId::fixture(source, 11);
        let mut shield = Shield {
            authorized: Some(source),
            fitted: Some(Fit {
                id,
                revision: 7,
                bone: 5,
                source: Pose::default(),
                mount: Pose::default(),
                scale: 1.,
                motion: Swing::default(),
            }),
            ..Default::default()
        };
        assert!(shield.reusable(source, id, 7));
        assert!(!shield.reusable(source, id, 8));
        assert!(!shield.reusable(source, ShieldId::fixture(source, 12), 7));
        let changed = ShieldSource::fixture(DrawState::character(3), false);
        assert!(!shield.reusable(changed, id, 7));
        let table = ShieldSource::fixture(draw, true);
        assert!(!shield.reusable(table, id, 7));
        assert!(
            matches!(table.slot(Some(id), shield.authorized), Some(ShieldSlot::Table(_, state)) if state == draw)
        );
        let refresh = |shield: &Shield| {
            let Some(ShieldSlot::Private { refresh, .. }) =
                source.slot(Some(id), shield.authorized)
            else {
                panic!("Expected a private shield")
            };
            refresh
        };
        assert!(!refresh(&shield));
        assert!(shield.revoke().is_none());
        assert!(refresh(&shield));
        assert!(shield.fitted.is_none());
        assert!(!shield.reusable(source, id, 7));
    }
}
