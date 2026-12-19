//! Map validated system callbacks to a client generation and one scoped
//! phase. Engine IDs, addresses and numeric game states stay in the provider.
use super::{Handle, Table, World, read, session};
use crate::{log, runtime};
use session::Phase;
use std::num::NonZeroU64;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Step {
    Visibility,
    Equipment,
    Visual,
    Timeline,
}

pub(crate) enum Event<'a> {
    Pending(&'a [Handle]),
    Complete(Step),
}

pub(crate) fn register() -> bool {
    for (step, name) in [
        (
            Step::Visibility,
            "ecl::equipment::VisualsVisibilityStateSystem",
        ),
        (Step::Equipment, "ecl::EquipmentVisualsSystem"),
        (Step::Visual, "ecl::VisualSystem"),
        (Step::Timeline, "ecl::TimelineSystem"),
    ] {
        if !session::watch(step, name, deliver) {
            log("Cannot register client updates");
            return false;
        }
    }
    session::on_state(|generation, state, replaced| {
        runtime::observe(NonZeroU64::new(generation), replaced || leaving(state));
    });
    if !session::initialize() {
        log("Client systems unavailable");
        return false;
    }
    true
}

fn leaving(id: u32) -> bool {
    matches!(id, 7 | 13 | 15 | 19)
}

fn deliver(w: World, generation: u64, step: Step, phase: Phase, system: usize) {
    let Some(generation) = NonZeroU64::new(generation) else {
        return;
    };
    if w.ptr == 0 || w.client == 0 {
        return;
    }
    let state = w.state();
    if !session::playing(state) {
        if leaving(state) {
            runtime::retire();
        }
        return;
    }
    if phase == Phase::After {
        runtime::dispatch(w, generation, Event::Complete(step));
    } else if step == Step::Visibility {
        // The system wrapper and generation were checked under the session
        // lock. Borrow only for the synchronous callback before queue drain.
        let handles = unsafe { pending(&system) };
        runtime::dispatch(w, generation, Event::Pending(handles));
    }
}

unsafe fn pending(system: &usize) -> &[Handle] {
    let Some(address) = system.checked_add(16) else {
        return &[];
    };
    if *system == 0
        || !address.is_multiple_of(align_of::<Table<Handle, u8>>())
        || !read(address, size_of::<Table<Handle, u8>>())
    {
        return &[];
    }
    let queue = unsafe { &*(address as *const Table<Handle, u8>) };
    if !queue.valid(16384) {
        return &[];
    }
    unsafe { queue.keys.view() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_running_game_states_can_deliver_work() {
        for id in 0..256 {
            assert!(!(session::playing(id) && leaving(id)));
        }
        assert!(session::playing(16));
        assert!(leaving(19));
    }

    #[test]
    fn an_absent_or_misaligned_queue_is_never_borrowed() {
        for system in [0, 1, usize::MAX] {
            assert!(unsafe { pending(&system) }.is_empty());
        }
    }
}
