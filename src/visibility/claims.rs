//! One observation lifetime per displayed slot. The world table and the
//! copy provider share the protocol but read back different native state.
use super::{View, evaluate_scene, show_weapon};
use crate::{
    engine::{Handle, SlotVisual, valid},
    runtime::{Live, Subject},
    settings::{Modes, WeaponSet},
};
use gatekit_sdk::equipment::{
    receipt::{self, Confirmation, Outcome},
    visibility::{self, Observation, Resolution},
    withdraw::{self, Acknowledgement, Withdrawal},
};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    #[default]
    Release,
    Hide,
    Show,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Slot {
    pub item: Handle,
    pub visual: SlotVisual,
    pub drawn: bool,
    pub baseline: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Sample {
    world: u64,
    actor: Handle,
    view: View,
    dialogue: bool,
    modes: Modes,
    active: WeaponSet,
    revision: u64,
    slots: [Slot; 4],
}

impl Sample {
    fn retains(&self, previous: Option<&Self>, row: &Withdrawal) -> bool {
        // The public subject and item are opaque tokens. Compare actor
        // handles only within the two private samples. A new valid item
        // replaces the same visible slot in the host inspector.
        previous.is_some_and(|old| old.actor == self.actor)
            && row.world == self.world
            && row.view == self.view as u8
            && valid(self.slots[row.slot as usize].item)
    }
}

#[derive(Default)]
pub(crate) struct Decision {
    pub choices: [Choice; 4],
    receipts: [u64; 4],
    pub refreshed: bool,
}

impl Decision {
    pub fn needs_confirmation(&self) -> bool {
        self.receipts.iter().any(|&receipt| receipt != 0)
    }

    pub fn confirm(self, mut read: impl FnMut(usize) -> (u8, u8)) {
        let outcomes: Vec<_> = self
            .receipts
            .into_iter()
            .enumerate()
            .filter(|(_, receipt)| *receipt != 0)
            .map(|(i, receipt)| {
                let (applied, observed) = read(i);
                Outcome {
                    receipt,
                    applied,
                    observed,
                }
            })
            .collect();
        // A missing diagnostic acknowledgement cannot justify replaying a write.
        if !outcomes.is_empty() {
            let _ = crate::host::transform::<_, Confirmation>(receipt::SERVICE, &outcomes);
        }
    }
}

#[derive(Default)]
pub(crate) struct Claims {
    previous: Option<Sample>,
    observed: [Option<Withdrawal>; 4],
    lifetime: [u64; 4],
    choices: [Choice; 4],
}

impl Claims {
    pub fn active(&self) -> bool {
        self.observed.iter().any(Option::is_some)
    }

    /// A fallback model can consume the current off-hand choice, but cannot
    /// submit a second proposal or acknowledge the native table's receipt.
    pub fn shield(
        &self,
        live: &Live,
        actor: Handle,
        subject: &Subject,
        slot: Slot,
    ) -> Option<Decision> {
        let old = self.previous.as_ref()?;
        let previous = old.slots[1];
        if old.world != live.world_generation
            || old.actor != actor
            || old.view != subject.scene.view
            || old.dialogue != subject.scene.verified_speech
            || old.active != subject.active
            || old.modes[1] != subject.modes[1]
            || old.revision != live.services_revision
            || previous.item != slot.item
            || previous.drawn
            || previous.visual != slot.visual
            || self.observed[1].is_none()
        {
            return None;
        }
        let mut decision = Decision::default();
        decision.choices[1] = self.choices[1];
        Some(decision)
    }

    pub fn clear(&mut self) -> bool {
        self.previous = None;
        self.retire(|_| false)
    }

    /// A callback can replace one slot without changing the other three.
    /// Break that lifetime even if the original item returns before the next pass.
    pub fn invalidate(&mut self, stale: [bool; 4]) {
        if let Some(previous) = &mut self.previous {
            for (i, expired) in stale.iter().enumerate() {
                if *expired {
                    previous.slots[i] = Slot::default();
                    self.choices[i] = Choice::Release;
                }
            }
        }
        if !self.retire(|r| !stale[r.slot as usize]) {
            self.previous = None;
        }
    }

    fn retire(&mut self, keep: impl Fn(&Withdrawal) -> bool) -> bool {
        let expired: Vec<_> = self
            .observed
            .iter()
            .flatten()
            .filter(|r| !keep(r))
            .copied()
            .collect();
        if expired.is_empty() {
            return true;
        }
        let Some(answers) =
            crate::host::transform::<_, Acknowledgement>(withdraw::SERVICE, &expired)
                .filter(|answers| answers.len() == expired.len())
        else {
            return false;
        };
        let mut complete = true;
        for (row, ack) in expired.into_iter().zip(answers) {
            if ack.accepted == 1 {
                self.observed[row.slot as usize] = None;
            } else {
                complete = false;
            }
        }
        complete
    }

    pub fn resolve(
        &mut self,
        live: &Live,
        actor: Handle,
        subject: &Subject,
        slots: [Slot; 4],
        refresh: bool,
    ) -> Option<Decision> {
        let sample = Sample {
            world: live.world_generation,
            actor,
            view: subject.scene.view,
            dialogue: subject.scene.verified_speech,
            modes: subject.modes,
            active: subject.active,
            revision: live.services_revision,
            slots,
        };
        if !refresh && self.previous == Some(sample) {
            return Some(Decision {
                choices: self.choices,
                ..Default::default()
            });
        }
        let previous = self.previous.take();
        if !self.retire(|r| sample.retains(previous.as_ref(), r)) {
            return None;
        }
        let mut decision = Decision::default();
        let batch = self.batch(previous, &sample, subject);
        if !batch.is_empty() {
            decision.refreshed = true;
            let result = crate::host::transform::<_, Resolution>(visibility::SERVICE, &batch)?;
            if result.len() != batch.len() || result.iter().any(|r| r.choice > 2) {
                return None;
            }
            for (row, answer) in batch.iter().zip(result) {
                let i = row.slot as usize;
                self.observed[i] = Some(row.into());
                decision.choices[i] = match answer.choice {
                    1 => Choice::Hide,
                    2 => Choice::Show,
                    _ => Choice::Release,
                };
                decision.receipts[i] = answer.receipt;
            }
        }
        self.choices = decision.choices;
        self.previous = Some(sample);
        Some(decision)
    }

    fn batch(
        &mut self,
        previous: Option<Sample>,
        sample: &Sample,
        subject: &Subject,
    ) -> Vec<Observation> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let cinematic = evaluate_scene(&subject.scene).cinematic;
        let mut batch = Vec::new();
        for (i, slot) in sample
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| valid(s.item))
        {
            if previous.is_none_or(|old| {
                old.world != sample.world
                    || old.actor != sample.actor
                    || old.view != sample.view
                    || old.slots[i].item != slot.item
                    || old.slots[i].visual != slot.visual
            }) {
                self.lifetime[i] = NEXT.fetch_add(1, Ordering::Relaxed);
            }
            let target =
                slot.visual
                    .target(sample.world, sample.actor, slot.item, self.lifetime[i]);
            batch.push(target.observation(
                i as u8,
                &subject.scene,
                slot.drawn,
                slot.baseline,
                show_weapon(
                    i,
                    sample.modes[i],
                    sample.active,
                    cinematic,
                    false,
                    slot.drawn,
                ),
            ));
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{settings::Mode, visibility::Scene};

    #[test]
    fn replacing_one_item_and_returning_before_next_sample_reuses_only_the_other_lifetimes() {
        let subject = Subject::default();
        let sample = Sample {
            world: 2,
            actor: 9,
            view: View::Timeline,
            dialogue: true,
            modes: subject.modes,
            active: subject.active,
            revision: 11,
            slots: std::array::from_fn(|i| Slot {
                item: 44 + i as u64,
                ..Slot::default()
            }),
        };
        let mut claims = Claims::default();
        let initial = claims.batch(None, &sample, &subject);
        claims.previous = Some(sample);
        claims.choices = [Choice::Hide; 4];
        claims.invalidate([false, true, false, false]);
        let next = claims.batch(claims.previous, &sample, &subject);
        assert_eq!(next.len(), 4);
        assert_eq!(
            claims.choices,
            [Choice::Hide, Choice::Release, Choice::Hide, Choice::Hide]
        );
        for (i, (a, b)) in initial.iter().zip(next).enumerate() {
            assert_eq!(a.generation != b.generation, i == 1);
        }
    }

    #[test]
    fn a_forced_shield_refresh_cannot_replay_a_cached_choice_without_a_reply() {
        let live = Live {
            world_generation: 1,
            services_revision: 2,
            ..Default::default()
        };
        let actor = Subject {
            owner: 3,
            ..Default::default()
        };
        let mut slots = [Slot::default(); 4];
        slots[1].item = 4;
        let previous = Sample {
            world: live.world_generation,
            actor: actor.owner,
            view: actor.scene.view,
            dialogue: actor.scene.verified_speech,
            modes: actor.modes,
            active: actor.active,
            revision: live.services_revision,
            slots,
        };
        let mut claims = Claims {
            previous: Some(previous),
            ..Claims::default()
        };
        claims.choices[1] = Choice::Show;
        let resolve = |claims: &mut Claims, refresh| {
            claims
                .resolve(&live, actor.owner, &actor, slots, refresh)
                .map(|decision| decision.choices[1])
        };
        assert_eq!(resolve(&mut claims, false), Some(Choice::Show));
        // The fixture has no Host. A fresh request has no answer.
        assert_eq!(resolve(&mut claims, true), None);
        assert_eq!(resolve(&mut claims, false), None);
    }

    #[test]
    fn a_private_shield_must_use_the_exact_resolved_off_hand_without_a_second_receipt() {
        let mut live = Live {
            world_generation: 3,
            services_revision: 5,
            ..Default::default()
        };
        let mut actor = Subject {
            owner: 10,
            active: WeaponSet::Melee,
            ..Default::default()
        };
        let slot = Slot {
            item: 90,
            ..Default::default()
        };
        let mut sample = Sample {
            world: live.world_generation,
            actor: actor.owner,
            view: actor.scene.view,
            dialogue: false,
            modes: actor.modes,
            active: actor.active,
            revision: live.services_revision,
            slots: [Slot::default(); 4],
        };
        sample.slots[1] = slot;
        let mut claims = Claims::default();
        let row = claims.batch(None, &sample, &actor).remove(0);
        claims.previous = Some(sample);
        let choice = |c: &Claims, l: &Live, s: &Subject, slot| {
            c.shield(l, s.owner, s, slot).map(|d| {
                assert_eq!(d.receipts, [0; 4]);
                assert_eq!(d.choices[2], Choice::Release);
                d.choices[1]
            })
        };
        assert_eq!(choice(&claims, &live, &actor, slot), None);
        claims.observed[1] = Some((&row).into());
        claims.choices[2] = Choice::Show;
        for expected in [Choice::Show, Choice::Hide, Choice::Release] {
            claims.choices[1] = expected;
            assert_eq!(choice(&claims, &live, &actor, slot), Some(expected));
        }
        assert_eq!(
            choice(&claims, &live, &actor, Slot { item: 91, ..slot }),
            None
        );
        claims.previous.as_mut().unwrap().slots[1].drawn = true;
        assert_eq!(choice(&claims, &live, &actor, slot), None);
        claims.previous = Some(sample);
        actor.modes[3] = Mode::Hidden;
        assert_eq!(choice(&claims, &live, &actor, slot), Some(Choice::Release));
        actor.modes[1] = Mode::ALL
            .into_iter()
            .find(|&v| v != sample.modes[1])
            .unwrap();
        assert_eq!(choice(&claims, &live, &actor, slot), None);
        actor.modes[1] = sample.modes[1];
        live.services_revision += 1;
        assert_eq!(choice(&claims, &live, &actor, slot), None);
        live.services_revision -= 1;
        live.world_generation += 1;
        assert_eq!(choice(&claims, &live, &actor, slot), None);
    }

    #[test]
    fn replacing_or_reordering_items_only_changes_affected_lifetimes() {
        let mut claims = Claims::default();
        let actor = Subject::default();
        let mut sample = Sample {
            world: 3,
            actor: 10,
            view: View::World,
            dialogue: false,
            modes: actor.modes,
            active: actor.active,
            revision: 1,
            slots: [10, 20, 30, 40].map(|item| Slot {
                item,
                ..Slot::default()
            }),
        };
        let first = claims.batch(None, &sample, &actor);
        let before = sample;
        sample.slots.swap(1, 2);
        let moved = claims.batch(Some(before), &sample, &actor);
        for i in 0..4 {
            assert_eq!(moved[i].generation == first[i].generation, i == 0 || i == 3);
            assert_eq!(moved[i].item, first[[0, 2, 1, 3][i]].item);
            assert!(sample.retains(Some(&before), &(&first[i]).into()));
        }
        let before = sample;
        sample.slots[2] = Slot::default();
        assert!(!sample.retains(Some(&before), &(&moved[2]).into()));
        assert!(sample.retains(Some(&before), &(&moved[1]).into()));
        let removed = claims.batch(Some(before), &sample, &actor);
        assert_eq!(
            removed.iter().map(|r| r.slot).collect::<Vec<_>>(),
            [0, 1, 3]
        );
        for row in &removed {
            assert_eq!(row.generation, moved[row.slot as usize].generation);
        }
        let before = sample;
        sample.actor += 1;
        assert!(!sample.retains(Some(&before), &(&removed[0]).into()));
        let rebound = claims.batch(Some(before), &sample, &actor);
        assert!(
            removed
                .iter()
                .zip(&rebound)
                .all(|(a, b)| a.generation != b.generation)
        );
        let before = sample;
        sample.world += 1;
        let next = claims.batch(Some(before), &sample, &actor);
        assert!(
            next.iter()
                .zip(rebound)
                .all(|(a, b)| a.generation != b.generation)
        );
    }

    #[test]
    fn copy_visibility_preserves_the_game_item_and_ends_at_the_view_boundary() {
        let mut claims = Claims::default();
        let mut actor = Subject {
            owner: 10,
            scene: Scene {
                view: View::Timeline,
                timeline_shows_weapons: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut sample = Sample {
            world: 8,
            actor: 20,
            view: actor.scene.view,
            dialogue: false,
            modes: actor.modes,
            active: WeaponSet::Melee,
            revision: 1,
            slots: [Slot::default(); 4],
        };
        sample.slots[2].item = 30;
        let first = claims.batch(None, &sample, &actor).remove(0);
        assert_eq!(
            (first.cinematic, first.dialogue, first.slot, first.proposal),
            (1, 0, 2, 2)
        );
        assert_eq!(
            (first.model, first.skeleton, first.camera, first.visible),
            (0, 0, 0, 0)
        );
        let old = sample;
        sample.revision += 1;
        sample.modes[2] = Mode::CinematicsHidden;
        let second = claims.batch(Some(old), &sample, &actor).remove(0);
        assert_eq!(second.generation, first.generation);
        assert_eq!(second.proposal, 1);
        sample.slots[2].drawn = true;
        let drawn = claims.batch(Some(old), &sample, &actor).remove(0);
        assert_eq!((drawn.drawn, drawn.proposal), (1, 0));
        assert_ne!(
            claims.batch(None, &old, &actor)[0].generation,
            first.generation
        );
        actor.scene.view = View::World;
        sample.actor = actor.owner;
        sample.view = actor.scene.view;
        let original = claims.batch(Some(old), &sample, &actor).remove(0);
        assert_ne!(original.generation, first.generation);
        assert_ne!(original.subject, first.subject);
        assert_eq!(original.item, first.item);
        assert_eq!(original.cinematic, 0);
    }
}
