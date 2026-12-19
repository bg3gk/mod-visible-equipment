//! A skinned vertex shader may index the animation pool by the incoming
//! vertex ID. New vertices do not have such IDs. Select the game's existing
//! rest-pose path on this stowed draw only. No shared pose buffer is edited.
use super::{ACTIVE, Acquire, AtomicUsize, PLANS, Release, at, profile::Profile};
use crate::engine::hooks::{DRAW, Point};
use std::{cell::Cell, time::Duration};

type Setup = unsafe extern "system" fn(usize, usize, usize, usize);
static ANIMATED: AtomicUsize = AtomicUsize::new(0);
static PLAIN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static READY:Cell<Option<(u64,usize)>>=const{Cell::new(None)};
}

pub(super) fn declare(profile: &Profile, points: &mut Vec<Point>) {
    ANIMATED.store(at(profile.animated), Release);
    PLAIN.store(at(profile.plain), Release);
    for &rva in &profile.skin_slots {
        points.push(Point::table(
            "renderer.draw.material",
            rva,
            profile.animated,
            setup as *const () as usize,
        ));
    }
}

// Material and draw recording run consecutively on the same thread.
pub(super) fn ready(serial: u64, context: usize) -> bool {
    READY.take() == Some((serial, context))
}

fn split(object: usize, context: usize) -> Option<u64> {
    if !DRAW.active() || !ACTIVE.load(Acquire) || crate::geometry::device_lost() {
        return None;
    }
    let Ok(lock) = PLANS.try_read() else {
        return None;
    };
    let s = lock.as_ref()?;
    let plan = s
        .plans
        .iter()
        .find(|p| p.identity.part.drawable == object)?;
    let part = &plan.identity.part;
    (part.position != 0
        && plan.fragments.is_some()
        && s.published.elapsed() < Duration::from_millis(100)
        && super::allowed(context)
        && part.matches(object, part.model))
    .then_some(plan.serial)
}

unsafe extern "system" fn setup(object: usize, temp: usize, shader: usize, context: usize) {
    let use_rest = split(object, context);
    let target = if use_rest.is_some() {
        &PLAIN
    } else {
        &ANIMATED
    };
    let native: Setup = unsafe { std::mem::transmute(target.load(Acquire)) };
    unsafe { native(object, temp, shader, context) };
    READY.set(use_rest.map(|serial| (serial, context)));
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rest_pose_expires_on_republication_and_is_consumed_once() {
        let original = super::super::next_serial();
        let replacement = super::super::next_serial();
        READY.set(Some((original, 10)));
        assert!(!ready(replacement, 10));
        assert!(!ready(original, 10));
        READY.set(Some((original, 10)));
        assert!(!ready(original, 11));
        READY.set(Some((replacement, 10)));
        assert!(ready(replacement, 10));
        assert!(!ready(replacement, 10));
    }
}
