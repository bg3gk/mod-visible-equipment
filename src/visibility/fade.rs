//! Camera policy for temporary models and their separate emitters.
//! Each source belongs to the displayed actor, including a cinematic copy.
#![forbid(unsafe_code)]

/// An absent component and a failed lookup have different meanings.
#[derive(Debug, Copy, Clone, PartialEq)]
pub(crate) enum Sample {
    Unknown,
    Absent,
    Value(f32),
}
impl Sample {
    pub fn checked(value: f32) -> Self {
        if (0.0..=1.0).contains(&value) {
            Self::Value(value)
        } else {
            // NaN is unequal to itself. A persistent invalid reading must not
            // appear as a new state transition on every render update.
            Self::Unknown
        }
    }

    pub fn opacity(self) -> Option<f32> {
        match self {
            Self::Unknown => None,
            Self::Absent => Some(1.),
            Self::Value(v) => Some(v),
        }
    }
}

/// Actor names require the existing roster threshold in both cameras.
/// Only a confirmed absence of the fade component means full opacity.
pub(crate) fn selectable(samples: [Sample; 2]) -> bool {
    samples
        .into_iter()
        .all(|s| s.opacity().is_some_and(|a| (0.99..=1.).contains(&a)))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Fade {
    pub alpha: [f32; 2],
    #[cfg(feature = "fx-trace")]
    pub actor: [Sample; 2],
    #[cfg(feature = "fx-trace")]
    pub before: Option<[Sample; 2]>,
    #[cfg(feature = "fx-trace")]
    pub attached: bool,
}

/// None denotes an unreadable source. A verified actor without a fade
/// component has opacity one. A hidden or unavailable actor contributes zero.
pub(crate) fn requested(source: [Option<f32>; 2], attached: bool, views: [bool; 2]) -> [f32; 2] {
    std::array::from_fn(|i| {
        if !attached || !views[i] {
            return 0.;
        }
        source[i].filter(|a| (0.0..=1.0).contains(a)).unwrap_or(0.)
    })
}

/// A timeline input drives its own output. Otherwise preserve stronger
/// fading that the game already applies to the child, even at full source alpha.
pub(crate) fn effective(request: f32, child: f32, timeline: bool) -> f32 {
    if timeline {
        request
    } else if (0.0..=1.0).contains(&child) {
        request.min(child)
    } else {
        0.
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Change {
    pub original: f32,
    pub written: f32,
}

impl Change {
    pub fn first(original: f32, written: f32) -> Self {
        Self { original, written }
    }

    pub fn baseline(self, current: f32) -> f32 {
        if self.owns(current) {
            self.original
        } else {
            current
        }
    }

    pub fn owns(self, current: f32) -> bool {
        self.written.to_bits() == current.to_bits()
    }

    pub fn restore(self, current: &mut f32) -> bool {
        if !self.owns(*current) {
            return false;
        }
        *current = self.original;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_observations_are_stable_unknowns_and_request_zero() {
        for alpha in [-1., 1.01, f32::NAN, f32::INFINITY] {
            let sample = Sample::checked(alpha);
            assert_eq!(sample, Sample::Unknown);
            assert_eq!(sample, Sample::checked(alpha));
            assert_eq!(requested([sample.opacity(); 2], true, [true; 2]), [0.; 2]);
        }
        for alpha in [0., 0.25, 1.] {
            assert_eq!(Sample::checked(alpha).opacity(), Some(alpha));
        }
    }

    #[test]
    fn the_roster_distinguishes_an_absent_component_from_an_unknown_camera() {
        use Sample::*;
        for first in [Absent, Value(1.), Value(0.99)] {
            assert!(selectable([Absent, first]));
            for blocked in [
                Unknown,
                Value(0.989),
                Value(0.),
                Value(f32::NAN),
                Value(f32::INFINITY),
                Value(1.1),
            ] {
                assert!(!selectable([first, blocked]));
                assert!(!selectable([blocked, first]));
            }
        }
    }

    #[test]
    fn world_actor_and_copy_can_use_opposite_cameras() {
        let world = requested([Some(0.), Some(0.85)], true, [true; 2]);
        assert_eq!(
            requested(
                [Sample::Absent, Sample::Unknown].map(Sample::opacity),
                true,
                [true; 2]
            ),
            [1., 0.]
        );
        let copy = requested([Some(1.), Some(1.)], true, [true, false]);
        assert_eq!(world, [0., 0.85]);
        assert_eq!(copy, [1., 0.]);
        assert_eq!(requested([Some(1.); 2], false, [true; 2]), [0.; 2]);
        assert_eq!(requested([None, Some(f32::NAN)], true, [true; 2]), [0.; 2]);
        assert_eq!(
            requested([Some(0.5), Some(1.)], true, [false, true]),
            [0., 1.]
        );
    }

    #[test]
    fn unwritten_child_can_still_be_faded() {
        assert_eq!(effective(1., 0.3, false), 0.3);
        assert_eq!(effective(0.7, 0.3, false), 0.3);
        assert_eq!(effective(0.7, 0.3, true), 0.7);
        assert_eq!(effective(0., 0.3, true), 0.);
    }

    #[test]
    fn a_later_writer_owns_each_changed_field_independently() {
        let a = Change::first(0.7, 0.);
        let b = Change::first(0.4, 0.);
        assert_eq!(a.baseline(0.), 0.7);
        assert_eq!(b.baseline(0.2), 0.2);
        let mut actual = [0., 0.2];
        assert!(a.restore(&mut actual[0]));
        assert!(!b.restore(&mut actual[1]));
        assert_eq!(actual, [0.7, 0.2]);
        assert!(!a.owns(-0.0));
    }
}
