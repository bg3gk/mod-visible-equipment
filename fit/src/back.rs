//! Solve a carrier plane once, then follow its landmarks on each pose.
use crate::{Bounds, LANDMARKS, Pose, axes, clear_spine};
use glam::{Quat, Vec2, Vec3};
pub type Query<'a> = &'a dyn Fn(Vec3, Vec3, f32, f32) -> Option<f32>;
pub struct Carrier<'a> {
    pub scale: f32,
    pub joint: &'a dyn Fn(&str) -> Option<(i32, Pose)>,
    pub surface: Option<Query<'a>>,
}
impl Carrier<'_> {
    fn bone(&self, name: &str) -> Option<(i32, Pose)> {
        (self.joint)(name)
    }
    fn point(&self, name: &str) -> Option<Vec3> {
        self.bone(name).map(|b| b.1.position)
    }
}
#[derive(Clone, Copy)]
pub struct Frame {
    landmarks: [i32; 4],
    chest: Option<[i32; 2]>,
    correction: Pose,
}

impl Frame {
    pub fn fit(b: &Carrier) -> Option<(Self, Pose)> {
        let (landmarks, radius) =
            if let [Some(l), Some(r), Some(lo), Some(ro)] = LANDMARKS.map(|name| b.bone(name)) {
                ([l, r, lo, ro], 0.)
            } else {
                // Custom humanoids can supply only a central sheath. Construct a
                // torso through anatomical landmarks and start at sheath depth.
                let l = b.bone("Shoulder_L").or_else(|| b.bone("UpperArm_L"))?;
                let r = b.bone("Shoulder_R").or_else(|| b.bone("UpperArm_R"))?;
                let lo = b.bone("Hip_L").or_else(|| b.bone("Thigh_L"))?;
                let ro = b.bone("Hip_R").or_else(|| b.bone("Thigh_R"))?;
                let landmarks = [l, r, lo, ro];
                let pose = axes(landmarks.map(|(_, p)| p.position), b.scale)?;
                let radius = b
                    .point("Dummy_Sheath_Shield")
                    .or_else(|| b.point("Dummy_Sheath_Ranged"))
                    .map(|p| (p - pose.position).dot(pose.rotation * Vec3::Z))
                    .unwrap_or_else(|| (l.1.position - r.1.position).length() * 0.40)
                    .clamp(0.065 * b.scale, 0.23 * b.scale);
                (landmarks, radius)
            };
        let mut base = axes(landmarks.map(|(_, p)| p.position), b.scale)?;
        let chest = b
            .bone("Spine2_M")
            .zip(b.bone("Dummy_Sheath_Ranged"))
            .filter(|_| radius == 0.)
            .map(|((a, spine), (d, ranged))| {
                base = clear_spine(base, spine.position, ranged.position, b.scale);
                [a, d]
            });
        let mut correction = Pose::default();
        correction.position.z = radius;
        if b.surface.is_some() {
            let n = base.rotation * Vec3::Z;
            let probe = |local: Vec3| {
                let point = base.position + base.rotation * (local * b.scale) + n * radius;
                b.surface?(point, n, -0.064 * b.scale, 0.080 * b.scale).map(|d| d / b.scale)
            };
            // Local slopes from opposing probes resist isolated ornaments.
            let [middle, left, right, upper, lower] = [
                Vec3::ZERO,
                Vec3::X * 0.065,
                Vec3::NEG_X * 0.065,
                Vec3::Y * 0.12,
                Vec3::NEG_Y * 0.12,
            ]
            .map(probe);
            let mut offsets = [0.; 5];
            let mut used = 0;
            for h in [middle, left, right, upper, lower].into_iter().flatten() {
                offsets[used] = h;
                used += 1;
            }
            if used >= 3 {
                offsets[..used].sort_by(f32::total_cmp);
                let depth = offsets[used / 2].clamp(-0.026, 0.055);
                let slope = |p: Option<f32>, q: Option<f32>, distance: f32| match (p, q) {
                    (Some(x), Some(y)) if (x - depth).abs().max((y - depth).abs()) < 0.03 => {
                        ((x - y) / distance).clamp(-0.10, 0.10)
                    }
                    _ => 0.,
                };
                let normal = Vec3::new(-slope(left, right, 0.13), -slope(upper, lower, 0.24), 1.)
                    .normalize();
                correction.rotation = Quat::from_rotation_arc(Vec3::Z, normal);
                correction.position.z += depth * b.scale;
            }
        }
        let frame = Self {
            landmarks: landmarks.map(|(index, _)| index),
            chest,
            correction,
        };
        Some((frame, base.compose(correction)))
    }
    pub fn pose(self, scale: f32, bone_world: impl Fn(i32) -> Option<Pose>) -> Option<Pose> {
        let [Some(l), Some(r), Some(lo), Some(ro)] = self
            .landmarks
            .map(|bone| bone_world(bone).map(|p| p.position))
        else {
            return None;
        };
        let mut frame = axes([l, r, lo, ro], scale)?;
        if let Some([a, d]) = self.chest
            && let (Some(spine), Some(ranged)) = (bone_world(a), bone_world(d))
        {
            frame = clear_spine(frame, spine.position, ranged.position, scale);
        }
        Some(frame.compose(self.correction))
    }
}

/// Map the corrected socket pose to/from the carrier plane, with positions in
/// unscaled rig metres. The body transform is applied by the engine later.
pub fn into_plane(frame: Pose, bone: Pose, mount: Pose, scale: f32) -> Pose {
    let inv = frame.rotation.conjugate();
    Pose {
        position: inv * ((bone.position - frame.position) / scale + bone.rotation * mount.position),
        rotation: (inv * bone.rotation * mount.rotation).normalize(),
    }
}
pub fn into_bone(frame: Pose, bone: Pose, local: Pose, scale: f32) -> Pose {
    let inv = bone.rotation.conjugate();
    Pose {
        position: inv
            * ((frame.position - bone.position) / scale + frame.rotation * local.position),
        rotation: (inv * frame.rotation * local.rotation).normalize(),
    }
}

/// A minimal swing leaves the in-plane bearing of each item intact. Socket Y
/// is the normal on authored sheaths. Crossbows use the rail and limb plane.
pub fn parallel(mount: &mut Pose, source: Pose, bounds: Bounds, shield: bool, bow: bool) {
    let mut axis = mount.rotation * Vec3::Y;
    if shield {
        axis = -axis;
    } else if bow {
        let d = bounds.extent();
        let i = if d.x < d.y && d.x < d.z {
            0
        } else if d.y < d.z {
            1
        } else {
            2
        };
        let minor = mount.rotation * (source.rotation.conjugate() * Vec3::AXES[i]);
        if d[i] > 0. && minor.z.abs() > 0.5 {
            axis = minor;
        }
    }
    if !shield && axis.z < 0. {
        axis = -axis;
    }
    mount.rotation =
        (Quat::from_rotation_arc(axis.normalize(), Vec3::Z) * mount.rotation).normalize();
}

/// Estimate local thickness only where the previous layer overlaps this
/// item. A broad axe head above the shoulder must not lift the whole shield.
#[derive(Clone, Copy, Debug)]
struct Depth {
    middle: f32,
    half: f32,
}
#[derive(Debug)]
pub struct Footprint {
    lo: Vec2,
    hi: Vec2,
    layer: usize,
    depth: Depth,
    samples: Vec<Vec3>,
}

impl Footprint {
    const SAMPLES: usize = 128;

    pub fn new(
        mount: Pose,
        source: Pose,
        bounds: Bounds,
        scale: f32,
        layer: usize,
        mesh: Option<&[[Vec3; 3]]>,
    ) -> Self {
        // Streaming models can expose uninitialised or empty local boxes.
        // Retain a small footprint at the socket until geometry arrives.
        let bounds = if bounds.extent().is_finite()
            && bounds.centre().is_finite()
            && bounds.extent().min_element() >= 0.
            && bounds.extent().max_element() < 12.
        {
            bounds
        } else {
            Bounds {
                lo: source.position - Vec3::splat(0.018),
                hi: source.position + Vec3::splat(0.018),
            }
        };
        let q = mount.rotation * source.rotation.conjugate();
        // Scale about the authored source socket in local model space.
        let delta = q * ((bounds.centre() - source.position) * scale);
        let centre = mount.position + delta;
        let extent = bounds.extent() * (0.5 * scale);
        let axes = Vec3::AXES.map(|axis| (q.conjugate() * axis).abs().dot(extent));
        let span = Vec2::new(axes[0], axes[1]);
        let mut shape = Self {
            lo: centre.truncate() - span,
            hi: centre.truncate() + span,
            layer,
            depth: Self::bounded(layer, delta.z, axes[2]),
            samples: Vec::new(),
        };
        if let Some(mesh) = mesh.filter(|m| m.len() >= 12) {
            let count = mesh.len().min(Self::SAMPLES);
            let offset = mount.position.with_z(0.);
            shape.samples = (0..count)
                .map(|i| {
                    let [a, b, c] = mesh[i * mesh.len() / count];
                    offset + q * (((a + b + c) / 3. - source.position) * scale)
                })
                .collect();
            shape.depth = shape.section(shape.lo, shape.hi);
        }
        shape
    }
    fn bounded(layer: usize, middle: f32, half: f32) -> Depth {
        Depth {
            middle: middle.clamp(-0.09, 0.09),
            half: half.clamp(0.005, [0.024, 0.034, 0.026][layer]),
        }
    }
    fn section(&self, min: Vec2, max: Vec2) -> Depth {
        let mut depths = [0f32; Self::SAMPLES];
        let mut count = 0;
        for p in &self.samples {
            let xy = p.truncate();
            if xy.cmpge(min).all() && xy.cmple(max).all() {
                depths[count] = p.z;
                count += 1;
            }
        }
        if count < 8 {
            return self.depth;
        }
        depths[..count].sort_by(f32::total_cmp);
        let lo = depths[count / 8];
        let hi = depths[count - 1 - count / 8];
        Self::bounded(self.layer, 0.5 * (lo + hi), 0.5 * (hi - lo))
    }
    pub fn placement(&self, layers: &[(Self, f32)]) -> f32 {
        let mut z = (self.depth.half - 0.006).max(0.) - self.depth.middle;
        for (p, previous) in layers {
            if p.layer >= self.layer {
                continue;
            }
            let min = self.lo.max(p.lo);
            let max = self.hi.min(p.hi);
            if (max - min).min_element() <= 0. {
                continue;
            }
            let inner = p.section(min, max);
            let outer = self.section(min, max);
            let separation = (inner.half + outer.half) * if self.layer == 2 { 0.72 } else { 0.65 };
            let step = (separation + inner.middle - p.depth.middle + self.depth.middle
                - outer.middle)
                .clamp(0.006, p.depth.half + self.depth.half);
            z = z.max(previous + p.depth.middle + step - self.depth.middle);
        }
        z
    }
}
/// Centre a crossbow stock at the middle of the back without rotating it.
pub fn align(b: &Carrier, bone: Pose, light: bool, mount: &mut Pose) {
    let [Some(l), Some(r), Some(lo), Some(ro)] = LANDMARKS.map(|name| b.point(name)) else {
        return;
    };
    let Some(frame) = axes([l, r, lo, ro], b.scale) else {
        return;
    };
    let left = frame.rotation * Vec3::X;
    let up = frame.rotation * Vec3::Y;
    let rail = if light {
        Vec3::new(0.009681, -0.023912, -0.219297)
    } else {
        Vec3::new(0.011188, -0.008719, -0.165355)
    };
    let stock =
        bone.position + bone.rotation * ((mount.position + mount.rotation * rail) * b.scale);
    let axis = bone.rotation * mount.rotation * Vec3::Z;
    let dy = axis.dot(up);
    if dy.abs() < 0.1 {
        return;
    }
    let projected = stock + axis * ((frame.position - stock).dot(up) / dy);
    let correction = left * (frame.position - projected).dot(left);
    mount.position += bone.rotation.conjugate() * correction / b.scale;
}

use crate::profiles::{DB, hand_crossbow};
#[derive(Default)]
pub struct Occupancy {
    pub melee: bool,
    pub ranged: bool,
    pub blade: bool,
    pub shield: bool,
    pub staff: bool,
    pub blades: Vec<(String, f32)>,
}
pub fn direction(key: &str) -> f32 {
    match key {
        "Upper_R" | "Lower_L" | "Ranged" => 1.,
        "Upper_L" | "Lower_R" | "Shield" => -1.,
        _ => 0.,
    }
}

pub struct Socket<'a> {
    pub slot: usize,
    pub key: &'a str,
    pub native: i32,
    pub offset: Vec3,
    pub extent: Vec3,
    pub resource: &'a str,
    pub large: bool,
    pub light: bool,
    pub hand: bool,
    pub shield: bool,
    pub rig: &'a str,
    pub race: &'a str,
    pub width: f32,
    pub hip_guard: bool,
    pub padded: bool,
    pub civilian: bool,
    pub parent: Option<Pose>,
    pub normal: Vec3,
}
impl Socket<'_> {
    pub fn mount(&self, body: &Carrier, present: &Occupancy) -> (i32, Pose) {
        let native = self.native;
        let mut pose = Pose {
            position: self.offset,
            rotation: Quat::IDENTITY,
        };
        let key = self.key;
        let large = self.large;
        let hand = self.hand;
        let plane = DB.plane(self.rig, key).filter(|p| p.index() == native);
        let spine = DB
            .spine(self.rig, key)
            .filter(|p| p.index() == native && large && present.blade);
        if hand
            && let Some(result) = hand_crossbow(
                self.rig,
                self.race,
                self.width,
                plane.is_some(),
                self.slot == 3,
                present.shield,
                |key| body.bone(key).map(|(index, _)| index),
            )
        {
            return result;
        }
        let tailored = matches!(
            self.rig,
            "194c009e-d19b-8ec6-e1c8-85ec01cfa40e" | "58047479-d2b9-3711-5748-71c5490bc083"
        );
        if self.slot < 2
            && key == "Hip_R"
            && native == 26
            && tailored
            && self.hip_guard
            && self.resource == "564ac843-ea39-4fd9-b9ee-b37cee7e6734"
        {
            return (
                native,
                Pose {
                    position: Vec3::new(0.005977, -0.051601, -0.015942),
                    rotation: Quat::from_xyzw(0.095262, 0.009702, 0.001486, 0.995404).normalize(),
                },
            );
        }
        let layers = if present.melee { 0.01 } else { 0. };
        pose.position.y += direction(key)
            * if self.shield {
                if present.ranged {
                    0.05
                } else if present.melee {
                    0.024
                } else {
                    0.
                }
            } else if self.slot >= 2 {
                layers
            } else {
                0.
            };
        if let Some(p) = plane {
            let d = self.extent;
            let blade = self.slot < 2
                && matches!(key, "Upper_L" | "Upper_R")
                && d.z > 0.4
                && d.z > d.x * 1.65;
            let crowded = present.blades.iter().any(|(other, angle)| {
                other == key || (p.scalar(7).abs() > 8. && (p.scalar(7) - angle).abs() < 16.)
            });
            let padded = blade && tailored && self.padded;
            let mut depth = if large || hand { p.scalar(18) } else { 0. };
            if depth == 0. && self.rig == "9268a3a5-ddaf-67e0-45c1-5d003060262e" {
                depth = if blade {
                    if self.civilian { 0.101 } else { 0.076 }
                } else if self.shield {
                    if !present.ranged {
                        -0.035
                    } else if self.civilian {
                        -0.01
                    } else {
                        -0.022
                    }
                } else if large {
                    if !present.melee {
                        0.032
                    } else if self.civilian {
                        0.115
                    } else {
                        0.09
                    }
                } else if hand {
                    if self.civilian { 0.045 } else { 0.027 }
                } else if self.slot >= 2 && present.melee {
                    if self.civilian { 0.03 } else { 0.012 }
                } else {
                    0.
                };
            }
            pose.position += p.vector(11) * if padded { 0.013 } else { depth };
            let rotation = if let Some(sp) = spine {
                pose.position += sp.vector(5);
                sp.rotation(4)
            } else if self.light && p.rotation(19).is_some() {
                pose.position += p.vector(21);
                p.rotation(if crowded { 20 } else { 19 })
            } else if large {
                p.rotation(if crowded { 9 } else { 8 })
            } else if padded {
                p.rotation(14)
            } else if blade
                || (self.slot < 2 && present.ranged && direction(key) != 0. && !self.shield)
            {
                p.rotation(10)
            } else {
                None
            };
            if let Some(q) = rotation {
                pose.rotation = q
            }
            if large
                && present.staff
                && spine.is_none()
                && let Some(parent) = self.parent
            {
                align(body, parent, self.light, &mut pose);
            }
        } else if self.slot < 2
            && present.ranged
            && direction(key) != 0.
            && !self.shield
            && let Some(parent) = self.parent
        {
            let n = parent.rotation.conjugate() * self.normal;
            if n.is_normalized() {
                pose.rotation = Quat::from_rotation_arc(Vec3::Y, if n.y < 0. { -n } else { n })
            }
        }
        (native, pose)
    }
}

/// Non-planar sheaths can slide and rotate slightly to clear the garment mesh.
pub struct Contact<'a> {
    pub index: i32,
    pub scale: f32,
    pub normal: Vec3,
    pub source: Pose,
    pub bounds: Bounds,
    pub mesh: Option<&'a [[Vec3; 3]]>,
}
impl Contact<'_> {
    pub fn avoid(
        &self,
        carrier: &Carrier,
        bone: Pose,
        mount: &mut Pose,
        available: impl Fn() -> bool,
        clearance: impl Fn(&[Vec3], Vec3) -> Option<f32>,
    ) {
        let hips = [
            (carrier.joint)("Dummy_Sheath_Hip_L"),
            (carrier.joint)("Dummy_Sheath_Hip_R"),
        ];
        let normal = if let [Some(l), Some(r)] = hips
            && (self.index == l.0 || self.index == r.0)
        {
            (l.1.position - r.1.position).normalize_or_zero()
                * if self.index == l.0 { 1. } else { -1. }
        } else {
            self.normal
        };
        if normal.length_squared() < 0.9 {
            return;
        }
        let scale = self.scale * carrier.scale;
        let base = bone.position + bone.rotation * (mount.position * carrier.scale);
        let orientation = bone.rotation * mount.rotation * self.source.rotation.conjugate();
        let d = self.bounds.extent();
        let line = Vec3::AXES[crate::longest(d)];
        let axis = orientation * line;
        let span = axis * (d.max_element() * 0.48 * scale);
        let centre = orientation * ((self.bounds.centre() - self.source.position) * scale);
        let inward = self.mesh.and_then(|mesh| {
            crate::support_points(
                mesh,
                self.bounds.extent(),
                self.bounds.centre(),
                orientation.conjugate() * normal,
                &available,
            )
        });
        let points: Vec<Vec3> = if let Some(vertices) = inward {
            vertices
                .into_iter()
                .map(|p| orientation * ((p - self.source.position) * scale))
                .collect()
        } else {
            (0..10)
                .map(|i| centre + span * (i as f32 / 4.5 - 1.))
                .collect()
        };
        let mut probes = vec![Vec3::ZERO; points.len()];
        let tangent = normal.cross(axis).normalize_or_zero();
        let rot = bone.rotation.conjugate();
        let mut best = f32::INFINITY;
        let original = *mount;
        for (shift, angle) in [
            (0., 0.),
            (0.012, 0.),
            (-0.012, 0.),
            (0., 0.09),
            (0., -0.09),
            (0.018, 0.09),
            (-0.018, -0.09),
        ] {
            if !available() {
                break;
            }
            let movement = tangent * shift;
            let turn = Quat::from_axis_angle(normal, angle);
            for (p, &offset) in probes.iter_mut().zip(&points) {
                *p = base + movement + turn * offset;
            }
            let Some(depth) = clearance(&probes, normal) else {
                break;
            };
            let score = depth + shift.abs() * 0.35 + angle.abs() * 0.04;
            if score < best {
                best = score;
                let shift = depth;
                mount.position =
                    original.position + rot * (movement + normal * shift) / carrier.scale;
                mount.rotation = (rot * turn * bone.rotation * original.rotation).normalize();
            }
            if best < 0.001 {
                break;
            }
        }
    }
}
