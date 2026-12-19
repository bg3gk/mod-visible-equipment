//! A missing audio track is only harmless for a verified, unmodified timeline.
#![forbid(unsafe_code)]
use crate::engine::verified_timeline;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TrackKind {
    #[default]
    Unknown,
    Missing,
    Voice,
    Sound,
    Emotion,
    LookAt,
    Shot,
    Animation,
    Physics,
    Transform,
    ShowWeapon,
    ShowVisual,
    Attitude,
}
impl TrackKind {
    pub(crate) fn has_target(self) -> bool {
        matches!(
            self,
            Self::Animation
                | Self::Attitude
                | Self::ShowWeapon
                | Self::ShowVisual
                | Self::Transform
        )
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Observation {
    pub kind: TrackKind,
    pub target: [u8; 16],
    pub redirected: bool,
}

#[derive(Default)]
pub(crate) struct Classification {
    pub motion: bool,
    pub permitted: bool,
    pub controlled: Vec<[u8; 16]>,
}

/// A separate role is safe only while the timeline still binds it to
/// another actor. The provider checks these bindings on every sample.
pub(crate) fn classify(
    timeline: &str,
    role: [u8; 16],
    observed: impl ExactSizeIterator<Item = Observation>,
) -> Classification {
    let mut tracks = Vec::with_capacity(observed.len());
    let mut controlled = Vec::new();
    for observation in observed {
        let Observation {
            kind,
            target,
            redirected,
        } = observation;
        if kind == TrackKind::Unknown {
            return Classification::default();
        }
        let separate_role = kind.has_target() && target != role;
        if kind.has_target() && kind != TrackKind::Animation {
            if target == [0; 16] || redirected {
                return Classification::default();
            }
            if separate_role && !controlled.contains(&target) {
                controlled.push(target);
            }
        }
        tracks.push(Track {
            kind,
            separate_role,
            redirected,
        });
    }
    Classification {
        motion: ambient_motion(&tracks),
        permitted: speech_permits(timeline, &tracks),
        controlled,
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub(crate) struct Track {
    pub kind: TrackKind,
    pub separate_role: bool,
    pub redirected: bool,
}
/// A direct actor can be driven by an ordinary looping action with no
/// dialogue and no native weapons. Only passive tracks can accompany it.
pub(crate) fn ambient_motion(tracks: &[Track]) -> bool {
    tracks
        .iter()
        .any(|t| t.kind == TrackKind::Animation && !t.separate_role && !t.redirected)
        && tracks.iter().all(|t| match t.kind {
            TrackKind::Animation
            | TrackKind::Emotion
            | TrackKind::LookAt
            | TrackKind::Voice
            | TrackKind::Sound
            | TrackKind::Shot
            | TrackKind::Physics
            | TrackKind::ShowWeapon => true,
            TrackKind::Transform | TrackKind::ShowVisual | TrackKind::Attitude => {
                t.separate_role && !t.redirected
            }
            _ => false,
        })
}
#[derive(Clone, Copy)]
struct Profile {
    tracks: usize,
    audio: usize,
    size: usize,
    crc: u32,
}
static PROFILES: LazyLock<HashMap<&'static str, Profile>> = LazyLock::new(|| {
    include_str!("../assets/speech.csv")
        .lines()
        .filter_map(|line| {
            let mut p = line.split(',');
            Some((
                p.next()?,
                Profile {
                    tracks: p.next()?.parse().ok()?,
                    audio: p.next()?.parse().ok()?,
                    size: p.next()?.parse().ok()?,
                    crc: u32::from_str_radix(p.next()?.strip_prefix("0x")?, 16).ok()?,
                },
            ))
        })
        .collect()
});
pub(crate) fn speech_permits(timeline: &str, tracks: &[Track]) -> bool {
    let mut voice = false;
    let mut missing = false;
    let mut audio = 0;
    for t in tracks {
        match t.kind {
            TrackKind::Missing => {
                missing = true;
                audio += 1
            }
            TrackKind::Voice => {
                voice = true;
                audio += 1
            }
            TrackKind::Sound => audio += 1,
            TrackKind::Emotion | TrackKind::LookAt | TrackKind::Shot => {}
            TrackKind::ShowWeapon | TrackKind::ShowVisual | TrackKind::Attitude
                if t.separate_role && !t.redirected => {}
            _ => return false,
        }
    }
    let runtime = voice && !missing;
    let Some(p) = PROFILES
        .get(timeline)
        .filter(|p| p.tracks == tracks.len() && p.size > 0 && p.size <= 16 << 20)
    else {
        return runtime;
    };
    if runtime && audio == p.audio {
        return true;
    }
    if !runtime && audio != p.audio {
        return false;
    }
    if verified_timeline(timeline, p.size, p.crc) {
        audio == p.audio
    } else {
        runtime
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::resources::relative;
    #[test]
    fn separate_role_must_be_bound_and_unredirected() {
        let actor = [1; 16];
        let tool = [2; 16];
        let voice = Observation {
            kind: TrackKind::Voice,
            ..Default::default()
        };
        for kind in [
            TrackKind::Attitude,
            TrackKind::ShowWeapon,
            TrackKind::ShowVisual,
        ] {
            let observe = |target, redirected| {
                let action = Observation {
                    kind,
                    target,
                    redirected,
                };
                classify("", actor, [voice, action, action].into_iter())
            };
            let two = observe(tool, false);
            assert!(two.permitted);
            assert_eq!(two.controlled, [tool]);
            assert!(!observe(actor, false).permitted);
            assert!(!observe([0; 16], false).permitted);
            assert!(!observe(tool, true).permitted);
        }
    }

    #[test]
    fn speech_is_conservative() {
        assert_eq!(
            PROFILES.len(),
            include_str!("../assets/speech.csv").lines().count()
        );
        let mut tracks = [
            Track {
                kind: TrackKind::Voice,
                ..Default::default()
            },
            Track {
                kind: TrackKind::ShowVisual,
                separate_role: true,
                redirected: false,
            },
        ];
        assert!(speech_permits("unknown", &tracks));
        tracks[1].redirected = true;
        assert!(!speech_permits("unknown", &tracks));
        assert!(relative("Public/../wrong").is_none());
        assert_eq!(relative("C:/Game/Data/Public/test"), Some("Public/test"));
    }
}
