//! Publish observations and bone-local corrections using provider-issued identities.
#![forbid(unsafe_code)]
use crate::engine::{PlacementTarget, VisibilityTarget};
use gatekit_sdk::exchange::Exported;
use glam::{Quat, Vec3};
use std::sync::atomic::{AtomicU64, Ordering};
use ve_fit::Pose;
use ve_placement::placement::{self, Correction, Placement};

pub(crate) fn exports() -> impl Iterator<Item = Exported> {
    [
        gatekit_sdk::export_service!(ve_placement::placement),
        gatekit_sdk::export_service!(gatekit_sdk::ui::observe),
        gatekit_sdk::export_service!(gatekit_sdk::equipment::visibility),
        gatekit_sdk::export_service!(gatekit_sdk::equipment::receipt),
        gatekit_sdk::export_service!(gatekit_sdk::equipment::withdraw),
    ]
    .into_iter()
}

pub fn revision() -> u64 {
    crate::host::revision(placement::SERVICE).unwrap_or(0)
}

impl VisibilityTarget {
    pub fn observation(
        self,
        slot: u8,
        scene: &crate::visibility::Scene,
        drawn: bool,
        visible: bool,
        show: bool,
    ) -> gatekit_sdk::equipment::visibility::Observation {
        let ids = self.tokens();
        gatekit_sdk::equipment::visibility::Observation {
            world: ids.world,
            subject: ids.entity,
            item: ids.item,
            model: ids.model,
            skeleton: ids.skeleton,
            generation: ids.generation,
            // A view classification alone does not establish a camera identity.
            camera: 0,
            slot,
            view: scene.view as u8,
            drawn: drawn.into(),
            cinematic: crate::visibility::evaluate_scene(scene).cinematic.into(),
            dialogue: scene.verified_speech.into(),
            visible: visible.into(),
            proposal: if drawn {
                0
            } else if show {
                2
            } else {
                1
            },
        }
    }
}

#[derive(Default)]
pub(crate) struct FitReceipt {
    #[cfg(feature = "fx-trace")]
    pub(crate) details: Option<String>,
}

#[cfg(feature = "fx-trace")]
impl FitReceipt {
    fn delivered(request: &Placement, proposals: &[Correction]) -> Option<String> {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;

        let mut input = [0; Placement::SIZE];
        request.encode(&mut input)?;
        let mut details = format!(
            "pass={} request_sha256={:x} replies={}",
            request.pass,
            Sha256::digest(input),
            proposals.len()
        );
        for (index, proposal) in proposals.iter().take(8).enumerate() {
            let mut output = [0; Correction::SIZE];
            proposal.encode(&mut output)?;
            write!(
                details,
                " response_{index}_sha256={:x}",
                Sha256::digest(output)
            )
            .ok()?;
        }
        Some(details)
    }
}

impl PlacementTarget {
    pub fn modify(
        self,
        owner: &str,
        slot: usize,
        bone: i32,
        mount: &mut Pose,
        scale: &mut f32,
    ) -> FitReceipt {
        static PASS: AtomicU64 = AtomicU64::new(1);
        let (Some(ids), Ok(owner)) = (self.tokens(slot), owner.as_bytes().try_into()) else {
            return FitReceipt::default();
        };
        let request = Placement {
            owner,
            slot: slot as u32,
            bone,
            world: ids.world,
            entity: ids.entity,
            item: ids.item,
            model: ids.model,
            skeleton: ids.skeleton,
            generation: ids.generation,
            pass: PASS.fetch_add(1, Ordering::Relaxed),
            position: mount.position.to_array(),
            rotation: mount.rotation.to_array(),
            scale: *scale,
        };
        if let Some(proposals) = crate::host::transform(placement::SERVICE, &[request]) {
            (*mount, *scale) = resolve(*mount, *scale, &proposals);
            #[cfg(feature = "fx-trace")]
            if matches!(slot, 1..=3) {
                return FitReceipt {
                    details: FitReceipt::delivered(&request, &proposals),
                };
            }
        }
        FitReceipt::default()
    }
}

/// Every candidate is checked against the same original pose. A rejected
/// candidate leaves all earlier corrections in this pass intact.
pub(crate) fn resolve(base: Pose, size: f32, proposals: &[Correction]) -> (Pose, f32) {
    let mut pose = base;
    let mut scale = size;
    for correction in proposals {
        if correction.apply != 1 {
            continue;
        }
        let position = pose.position + Vec3::from_array(correction.offset);
        let delta = Quat::from_array(correction.rotation);
        if !delta.is_finite() || delta.length_squared() <= f32::MIN_POSITIVE {
            continue;
        }
        let rotation = (pose.rotation * delta).normalize();
        let factor = scale * correction.scale;
        if position.is_finite()
            && position.distance(base.position) <= 0.05
            && rotation.is_normalized()
            && rotation.dot(base.rotation).abs() >= 7.5f32.to_radians().cos()
            && factor.is_finite()
            && factor > 0.
            && (size * 0.75..=size * 1.25).contains(&factor)
        {
            pose = Pose { position, rotation };
            scale = factor;
        }
    }
    (pose, scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "fx-trace")]
    #[test]
    fn fit_receipt_tracks_the_pass_and_ordered_wire_replies() {
        use sha2::{Digest, Sha256};

        let mut request = Placement::decode(&[0; Placement::SIZE]).unwrap();
        request.pass = u64::MAX;
        let mut proposals = [Correction::SKIP; 9];
        proposals[0] = offset(0.04);
        let row = FitReceipt::delivered(&request, &proposals).unwrap();
        let mut input = [0; Placement::SIZE];
        request.encode(&mut input).unwrap();
        assert!(row.starts_with(&format!(
            "pass={} request_sha256={:x} replies=9 ",
            u64::MAX,
            Sha256::digest(input)
        )));
        for (i, value) in proposals.iter().take(8).enumerate() {
            let mut bytes = [0; Correction::SIZE];
            value.encode(&mut bytes).unwrap();
            assert!(row.contains(&format!("response_{i}_sha256={:x}", Sha256::digest(bytes))));
        }
        assert!(!row.contains("response_8_"));
        request.pass -= 1;
        assert_ne!(FitReceipt::delivered(&request, &proposals).unwrap(), row);
    }

    fn offset(z: f32) -> Correction {
        Correction {
            apply: 1,
            offset: [0., 0., z],
            ..Correction::SKIP
        }
    }
    #[test]
    fn repeated_fit_keeps_five_millimetres() {
        let base = Pose::default();
        for _ in 0..10 {
            let (pose, scale) = resolve(base, 1., &[offset(0.005)]);
            assert_eq!(pose.position, Vec3::Z * 0.005);
            assert_eq!(scale, 1.);
        }
    }
    #[test]
    fn reject_entire_excess_or_invalid_correction() {
        let base = Pose::default();
        let first = Correction {
            scale: 1.2,
            ..offset(0.04)
        };
        for invalid in [
            offset(0.04),
            offset(f32::NAN),
            Correction {
                rotation: [0.; 4],
                ..offset(0.001)
            },
            Correction {
                scale: 1.1,
                ..offset(0.001)
            },
            Correction {
                rotation: Quat::from_rotation_x(16f32.to_radians()).to_array(),
                ..offset(0.001)
            },
        ] {
            let (pose, scale) = resolve(base, 1., &[first, invalid]);
            assert_eq!(pose.position, Vec3::Z * 0.04);
            assert_eq!(pose.rotation, Quat::IDENTITY);
            assert_eq!(scale, 1.2);
        }
    }
    #[test]
    fn correction_multiplies_on_the_right() {
        let base = Pose {
            rotation: Quat::from_rotation_z(1.),
            ..Pose::default()
        };
        let delta = Quat::from_rotation_y(0.15);
        let (p, _) = resolve(
            base,
            1.,
            &[Correction {
                rotation: delta.to_array(),
                ..offset(0.)
            }],
        );
        assert!(p.rotation.abs_diff_eq(base.rotation * delta, 1e-6));
        assert!(!p.rotation.abs_diff_eq(delta * base.rotation, 1e-6));
    }
}
