//! A dummy overrides the character's own published state. The absence of
//! both components is meaningful for characters without a weapon wardrobe.
use super::{Handle, Types, World, ecs::ComponentState, memory::try_field};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Observation {
    #[default]
    Unknown,
    Absent,
    Character(u8),
    Dummy(u8),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DrawState(Observation);

impl DrawState {
    #[cfg(test)]
    pub(crate) fn character(value: u8) -> Self {
        Self(Observation::Character(value))
    }

    pub(crate) fn stowed(self) -> bool {
        matches!(
            self.0,
            Observation::Character(0 | 3) | Observation::Dummy(0 | 3)
        )
    }

    pub(in crate::engine) fn allows_private_shield(self) -> bool {
        self.stowed() || self.0 == Observation::Absent
    }

    fn sample(mut read: impl FnMut(bool) -> Observation) -> Self {
        let dummy = read(true);
        Self(if dummy == Observation::Absent {
            read(false)
        } else {
            dummy
        })
    }
}

impl Types {
    pub(crate) fn drawn_state(self, w: World, h: Handle) -> DrawState {
        DrawState::sample(|dummy| {
            let id = if dummy { self.dummy_drawn } else { self.drawn };
            // A short component or expired salt cannot authorize fallback.
            unsafe { observe(w.component_state(h, id), || w.size(id), dummy) }
        })
    }
}

// A present component and its size must refer to the same live registration.
unsafe fn observe(
    state: Option<ComponentState>,
    size: impl FnOnce() -> usize,
    dummy: bool,
) -> Observation {
    let offset = if dummy { 0 } else { 0x14 };
    match state {
        Some(ComponentState::Absent) => Observation::Absent,
        Some(ComponentState::Present(p)) if size() > offset => {
            let Some(value) = (unsafe { try_field(p, offset) }) else {
                return Observation::Unknown;
            };
            if dummy {
                Observation::Dummy(value)
            } else {
                Observation::Character(value)
            }
        }
        _ => Observation::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmed_dummy_absence_allows_the_character_read() {
        for state in [
            Observation::Unknown,
            Observation::Dummy(1),
            Observation::Dummy(3),
        ] {
            let draw = DrawState::sample(|dummy| {
                assert!(dummy);
                state
            });
            assert_eq!(draw.0, state);
        }
        for state in [
            Observation::Unknown,
            Observation::Absent,
            Observation::Character(0),
        ] {
            let mut calls = Vec::new();
            let draw = DrawState::sample(|dummy| {
                calls.push(dummy);
                if dummy { Observation::Absent } else { state }
            });
            assert_eq!(calls, [true, false]);
            assert_eq!(draw.0, state);
        }
        let absent = DrawState(Observation::Absent);
        assert!(!absent.stowed());
        assert!(absent.allows_private_shield());
    }

    #[test]
    fn missing_short_and_unreadable_layouts_cannot_authorize_a_shield() {
        let data = [0u8; 21];
        for dummy in [false, true] {
            let offset = if dummy { 0 } else { 20 };
            for (state, len) in [
                (None, data.len()),
                (Some(ComponentState::Expired), data.len()),
                (
                    Some(ComponentState::Present(data.as_ptr() as usize)),
                    offset,
                ),
                (Some(ComponentState::Present(usize::MAX)), data.len()),
            ] {
                let draw = DrawState(unsafe { observe(state, || len, dummy) });
                assert_eq!(draw.0, Observation::Unknown);
                assert!(!draw.stowed() && !draw.allows_private_shield());
            }
        }
    }

    #[test]
    fn character_and_dummy_draw_publications_remain_distinct() {
        for value in 0..=u8::MAX {
            let mut data = [0u8; 21];
            data[0] = value;
            data[20] = u8::MAX - value;
            let get = |dummy| {
                let component = ComponentState::Present(data.as_ptr() as usize);
                DrawState(unsafe { observe(Some(component), || data.len(), dummy) })
            };
            assert_eq!(get(true).0, Observation::Dummy(value));
            assert_eq!(get(false).0, Observation::Character(u8::MAX - value));
            for state in [Observation::Dummy(value), Observation::Character(value)] {
                assert_eq!(DrawState(state).stowed(), matches!(value, 0 | 3));
                assert_eq!(
                    DrawState(state).allows_private_shield(),
                    matches!(value, 0 | 3)
                );
            }
        }
        assert_ne!(
            DrawState(Observation::Character(0)),
            DrawState(Observation::Dummy(0))
        );
    }
}
