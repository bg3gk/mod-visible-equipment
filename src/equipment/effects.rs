//! One halo per belt prop. Keep model selection and the attachment maths
//! independent of the native particle manager.
#[cfg(feature = "fx-trace")]
use crate::engine::EffectSample;
pub(super) use crate::engine::belt::Resources as Effects;
use crate::engine::{
    Bounds, Transform, World,
    belt::{EffectState, Emitter, StartError},
};
use glam::{Quat, Vec3};

#[derive(Default)]
pub(super) struct Halo {
    #[cfg(feature = "fx-trace")]
    pub(super) emitter: Option<Vec3>,
    #[cfg(feature = "fx-trace")]
    pub(super) issued: bool,
    lease: Option<Emitter>,
    attempts: Attempts,
}

#[derive(Default)]
struct Attempts {
    count: u8,
    rejected: bool,
}
impl Attempts {
    fn allowed(&self) -> bool {
        self.count < 4 && !self.rejected
    }
    fn record(&mut self, accepted: bool) {
        self.count += 1;
        self.rejected = !accepted;
    }
    fn observe(&mut self, state: EffectState) {
        // Only confirmed playback completes a launch. A reserved handle
        // or a component still loading cannot renew the failure budget.
        if state == EffectState::Playing {
            *self = Self::default();
        }
    }
}
/// Project onto the outer face of the thinnest local dimension.
fn outer(bounds: Bounds, q: Quat, front: Vec3) -> Vec3 {
    let normal = q.conjugate() * front;
    let d = bounds.extent();
    let mut p = bounds.centre();
    let i = if d.x <= d.y && d.x <= d.z {
        0
    } else if d.y <= d.z {
        1
    } else {
        2
    };
    p[i] += 0.5 * d[i].copysign(normal[i]);
    p
}

impl Halo {
    pub fn stop(&mut self, w: World, effects: &mut Effects) {
        if let Some(lease) = self.lease.take() {
            effects.stop(w, lease)
        }
        *self = Self::default();
    }
    pub fn update(
        &mut self,
        w: World,
        effects: &mut Effects,
        item: &super::belt::HaloSource,
    ) -> bool {
        let key = item.key;
        if key.is_empty() {
            self.stop(w, effects);
            return false;
        }
        let pose = item.pose;
        let size = item.bounds.extent().max_element() * pose.scale.x / 0.19;
        let front = item.placed.front;
        let position = pose.position + pose.q * (outer(item.bounds, pose.q, front) * pose.scale);
        if !(0. < size && size < 10.) || !position.is_finite() || !pose.q.is_finite() {
            self.stop(w, effects);
            return false;
        }
        let target = Transform {
            position,
            q: pose.q,
            scale: Vec3::splat(size),
        };
        #[cfg(feature = "fx-trace")]
        {
            self.emitter = Some(position);
            self.issued = false;
        }
        if self.lease.is_none() {
            if !self.attempts.allowed() {
                return false;
            }
            self.lease = match effects.play(w, &item.placed, key, target) {
                Ok(lease) => Some(lease),
                Err(StartError::Retiring | StartError::AwaitingInputs) => return false,
                Err(StartError::Rejected | StartError::Unconfirmed) => None,
            };
            #[cfg(feature = "fx-trace")]
            {
                self.issued = self.lease.is_some();
            }
            self.attempts.record(self.lease.is_some());
            crate::log(format!(
                "Halo {key} attempt={} started={}",
                self.attempts.count,
                self.lease.is_some() as u8
            ));
            // Play schedules creation on the issuing ECS command buffer.
            // The handle is reserved, but its storage is not readable in this batch.
            return false;
        }
        if let Some(effect) = &mut self.lease {
            let state = effect.update(w, &item.placed, target);
            self.attempts.observe(state);
            match state {
                EffectState::Lost => {
                    if let Some(lease) = self.lease.take() {
                        effects.stop(w, lease);
                    }
                }
                EffectState::Playing => return true,
                EffectState::Loading => {}
            }
        }
        false
    }
    #[cfg(feature = "fx-trace")]
    pub fn diagnostic(&self, w: World) -> EffectSample {
        self.lease
            .as_ref()
            .map_or_else(EffectSample::default, |lease| lease.diagnostic(w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejection_requires_a_new_target() {
        let mut attempts = Attempts::default();
        attempts.record(false);
        assert!(!attempts.allowed());
        assert!(Attempts::default().allowed());
    }
    #[test]
    fn repeated_playback_loss_does_not_exhaust_the_budget_of_one_prop() {
        let mut attempts = Attempts::default();
        for _ in 0..12 {
            assert!(attempts.allowed());
            attempts.record(true);
            attempts.observe(EffectState::Loading);
            assert_eq!(attempts.count, 1);
            attempts.observe(EffectState::Playing);
            attempts.observe(EffectState::Lost);
        }
        assert!(attempts.allowed());
    }

    #[test]
    fn losing_an_unpublished_effect_still_counts_as_a_failed_launch() {
        let mut attempts = Attempts::default();
        for _ in 0..4 {
            assert!(attempts.allowed());
            attempts.record(true);
            attempts.observe(EffectState::Loading);
            attempts.observe(EffectState::Lost);
        }
        assert!(!attempts.allowed());
    }
}
