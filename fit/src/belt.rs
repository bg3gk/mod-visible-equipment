//! Belt placement uses a pose and local surface queries.
use crate::{
    Pose,
    motion::{Swing, Tuning},
    profiles::DB,
    support_points,
};
use glam::{Quat, Vec3};

pub struct Body<'a> {
    pub rig: &'a str,
    pub form: &'a str,
    pub visual: &'a str,
    pub armour: &'a str,
    pub scale: f32,
    pub heavy: bool,
    pub equipped: bool,
    pub bare: bool,
    pub bone: &'a dyn Fn(&str) -> Option<(i32, Pose)>,
    pub bound: &'a dyn Fn(Vec3, Vec3, f32) -> f32,
    pub surface: &'a dyn Fn(Vec3, Vec3, f32, f32) -> Option<f32>,
}
impl Body<'_> {
    fn bone(&self, name: &str) -> Option<(i32, Pose)> {
        (self.bone)(name)
    }
    fn point(&self, name: &str) -> Option<Vec3> {
        self.bone(name).map(|(_, p)| p.position)
    }
}
pub struct Item<'a> {
    pub root: &'a str,
    pub extent: Vec3,
    pub centre: Vec3,
    pub area: f32,
    pub mesh: Option<&'a [[Vec3; 3]]>,
    pub scale: Option<f32>,
    pub rotation: Quat,
    pub small: bool,
    pub book: bool,
    pub scroll: bool,
    pub grenade: bool,
}
const HALFLING: &str = "6cd52578-f3ab-b6de-88e2-0a99b8889f87";
pub const ELF: &str = "58047479-d2b9-3711-5748-71c5490bc083";
pub struct Waist {
    pub centre: Vec3,
    pub up: Vec3,
    pub left: Vec3,
    pub front: Vec3,
    pub rotation: Quat,
    pub width: f32,
    pub scale: f32,
}
impl Waist {
    fn lateral(slot: usize) -> f32 {
        [-0.78, -0.27, 0.27, 0.78][slot]
    }
    pub fn outward(&self, slot: usize, equipped: bool) -> Vec3 {
        let depth = self.width * if slot == 0 || slot == 3 { 0.62 } else { 0.8 }
            + if equipped { 0.022 } else { 0. };
        (self.left * (Self::lateral(slot) * self.width) + self.front * depth).normalize()
    }
}
pub fn waist(b: &Body<'_>) -> Option<Waist> {
    let p = DB.waist(b.rig);
    let rig = p.map(|p| p.text(1)).unwrap_or("Sheath");
    let pair = |side: &str| {
        let names = [format!("Dummy_Sheath_Hip_{side}"), format!("Hip_{side}")];
        let first = usize::from(rig == "Pelvis");
        b.point(&names[first])
            .or_else(|| b.point(&names[1 - first]))
    };
    let l = pair("L")?;
    let r = pair("R")?;
    let spine = b
        .point(if rig == "Spine2" {
            "Spine2_M"
        } else {
            "Spine1_M"
        })
        .or_else(|| b.point("Spine2_M"))?;
    let root = b.point("Root_M").or_else(|| b.point("Pelvis_M"))?;
    let left = (l - r).normalize_or_zero();
    let up = (spine - root).normalize_or_zero();
    let width = l.distance(r);
    let mut centre = (l + r) * 0.5;
    if p.is_none() {
        let ul = b.point("Dummy_Sheath_Upper_L")?;
        let ur = b.point("Dummy_Sheath_Upper_R")?;
        let shoulder = (ul - ur).normalize_or_zero();
        let height = ((ul + ur) * 0.5 - centre).dot(up);
        if !(0.14..=0.8).contains(&width)
            || !(0.10..=1.).contains(&height)
            || left.dot(up).abs() >= 0.45
            || left.dot(shoulder) <= 0.55
        {
            return None;
        }
    }
    let front = up.cross(left).normalize_or_zero();
    if !centre.is_finite() || front.length_squared() < 0.5 {
        return None;
    }
    let up = left.cross(front).normalize();
    let scale = p.map_or(1., |p| b.scale / p.scalar(4));
    if let Some(p) = p {
        centre += up * p.scalar(3) * scale
    }
    let swing = Quat::from_rotation_arc(Vec3::Y, up);
    let local = swing.conjugate() * left;
    Some(Waist {
        centre,
        up,
        left,
        front,
        rotation: swing * Quat::from_rotation_y((-local.z).atan2(local.x)),
        width: (width * 0.5).clamp(0.125, 0.33),
        scale,
    })
}
fn adjustment(b: &Body<'_>, w: &Waist, scroll: bool, i: usize) -> f32 {
    let Some(p) = DB.waist(b.rig) else { return 0. };
    let mut d = p.four(2)[i];
    if !p.text(5).is_empty()
        && (p.text(5) == b.form
            || (b.rig == "aefea06b-163c-6dfc-2993-9cf8ee9895f1"
                && b.form == "55837c0f-0171-4020-a4a3-dd6de7ffc134"))
    {
        d = p.four(6)[i];
    } else if b.rig == "194c009e-d19b-8ec6-e1c8-85ec01cfa40e"
        && b.visual == "c17ddc5b-e0a1-482e-9684-bf31cdbaaeb0"
    {
        let folded = ((0.279 - w.width / w.scale) / 0.048).clamp(0., 1.);
        let pad = if scroll {
            [0.033, 0.044, 0.053, 0.025]
        } else {
            [0.053, 0., 0., 0.]
        };
        d = [if scroll { 0.0609 } else { 0.0489 }, 0.0684, 0.0608, 0.0950][i] + folded * pad[i];
    }
    d *= w.scale;
    if scroll {
        d += match (b.rig, b.armour) {
            (_, "UNI_Astarion_StarterArmor") if i == 3 => 0.010,
            (ELF, "ARM_Plate_Body") => [0., 0.005, -0.004, 0.018][i],
            (ELF, "ARM_Padded_Body") => [0., 0.005, 0., 0.009][i],
            (HALFLING, "ARM_Padded_Body") => [0., 0., -0.005, 0.006][i],
            (HALFLING, "ARM_Plate_Body") => [0., 0., 0.003, 0.005][i],
            _ => 0.,
        }
    }
    d
}
pub struct Mount {
    pub local: Pose,
    pub arm: Vec3,
    pub pivot: Vec3,
    pub scale: f32,
    pub tune: Tuning,
    pub bone: i32,
    pub quality: Quality,
    /// Signed clearance of the selected support. Negative means inset.
    pub gap: Option<f32>,
    pub hits: usize,
    pub near_hits: usize,
    pub patch_gap: Option<f32>,
    /// A large disagreement can indicate simulated clothing in its
    /// initial pose. Ask for a second sample, without clamping the gear.
    pub verify_surface: bool,
    anchors: [Option<Influence>; 2],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    Estimate,
    Partial,
    Contact,
}

/// Bind a point to the local triangle formed by the pelvis, the nearby
/// hip and the lower spine. Store relative poses only, so movement of the
/// whole rig passes through unfiltered even when inertia is disabled.
struct Influence {
    bone: i32,
    bind: Pose,
    weight: f32,
    limit: f32,
}
pub const DRIVERS: [&[&str]; 3] = [
    &["Dummy_Sheath_Hip_L", "Hip_L", "Thigh_L", "UpperLeg_L"],
    &["Dummy_Sheath_Hip_R", "Hip_R", "Thigh_R", "UpperLeg_R"],
    &["Spine1_M", "Spine2_M"],
];
fn anchors(body: &Body<'_>, waist: &Waist, parent: Pose, point: Vec3) -> [Option<Influence>; 2] {
    let offset = point - waist.centre;
    let side = offset.dot(waist.left);
    let lateral = (side.abs() / waist.width).clamp(0., 1.);
    let driver = |index: usize| DRIVERS[index].iter().find_map(|name| body.bone(name));
    let hip = driver(usize::from(side < 0.));
    let spine = driver(2);
    let upper = spine.map_or(0., |(_, p)| {
        let span = (p.position - waist.centre)
            .dot(waist.up)
            .max(waist.width * 0.55);
        (offset.dot(waist.up) / span).clamp(0.1, 0.85)
    });
    let influence = |(bone, pose): (i32, Pose), weight, limit: f32| Influence {
        bone,
        bind: pose.inverse().compose(parent),
        weight,
        limit: limit * waist.scale,
    };
    [
        hip.map(|p| influence(p, lateral * (1. - 0.55 * upper), 0.055)),
        spine.map(|p| influence(p, upper * (1. - 0.65 * lateral), 0.12)),
    ]
}
struct Contact {
    pub highest: f32,
    pub anchor: Vec3,
    pub distance: f32,
    pub penetration: f32,
    pub deepest: Vec3,
    probes: [(Vec3, f32); 25],
    count: usize,
}
impl Contact {
    fn new() -> Self {
        Self {
            highest: f32::NEG_INFINITY,
            anchor: Vec3::ZERO,
            distance: f32::NEG_INFINITY,
            penetration: f32::NEG_INFINITY,
            deepest: Vec3::ZERO,
            probes: [(Vec3::ZERO, 0.); 25],
            count: 0,
        }
    }
    fn include(&mut self, sample: Vec3, height: f32, distance: f32) {
        if let Some(probe) = self.probes.get_mut(self.count) {
            *probe = (sample, distance);
            self.count += 1;
        }
        if distance > self.penetration {
            self.penetration = distance;
            self.deepest = sample;
        }
        let score = distance + height * 0.15;
        if score > self.highest {
            self.highest = score;
            self.distance = distance;
            self.anchor = sample;
        }
    }
    /// A single raised vertex can give an exact pivot while the entire
    /// remaining face hangs in air. Compare the nearest quarter of the 5x5
    /// inward samples after clearance, allowing for a rounded item.
    fn patch(&mut self, movement: f32, scale: f32) -> (usize, f32) {
        let probes = &mut self.probes[..self.count];
        let near = probes
            .iter()
            .filter(|&&(_, d)| movement - d <= 0.008 * scale)
            .count();
        let size = probes.len().div_ceil(4).max(2).min(probes.len());
        if size == 0 {
            return (0, f32::INFINITY);
        }
        probes.select_nth_unstable_by(size - 1, |a, b| b.1.total_cmp(&a.1));
        let gap = probes[..size]
            .iter()
            .map(|&(_, d)| (movement - d).max(0.))
            .sum::<f32>()
            / size as f32;
        (near, gap)
    }
    /// In a deformed position stream the original skin palette is absent.
    /// Estimate local joint influence from the garment patch touched by
    /// this prop. Give nearby supported cloth greater weight than a seam.
    fn centre(
        &self,
        anchor: Vec3,
        movement: f32,
        rotation: Quat,
        normal: Vec3,
        scale: f32,
    ) -> Vec3 {
        let mut weight = 0.;
        let mut offset = Vec3::ZERO;
        for &(p, depth) in &self.probes[..self.count] {
            let gap = movement - depth;
            if gap > 0.008 * scale {
                continue;
            }
            let delta = rotation * (p - anchor) - normal * gap;
            let w = (1. + delta.length_squared() / (0.035 * scale).powi(2)).recip();
            offset += w * delta;
            weight += w;
        }
        offset / weight.max(1.)
    }
    /// If the top sample is separated from a raised seam or a thicker
    /// lower part, pivot on that seam. Do not leave an unattached pivot
    /// in midair after limiting the maximum penetration.
    fn support(&self, inset: f32, tolerance: f32) -> (Vec3, f32) {
        if self.penetration - self.distance + inset > tolerance {
            (self.deepest, self.penetration - inset)
        } else {
            (self.anchor, self.distance - inset)
        }
    }
}
pub fn fit(
    body: &Body<'_>,
    item: Item<'_>,
    i: usize,
    available: impl Fn() -> bool,
    modify: impl FnOnce(i32, &mut Pose, &mut f32),
) -> Option<Mount> {
    if i >= 4 {
        return None;
    }
    let Item {
        centre: origin,
        extent: d,
        area,
        mesh,
        small,
        scroll,
        book,
        ..
    } = item;
    let w = waist(body)?;
    let (bone, parent) = body.bone("Pelvis_M").or_else(|| body.bone("Root_M"))?;
    if !d.is_finite() || d.min_element() <= 0. {
        return None;
    }
    let size = if scroll {
        0.19
    } else if book {
        0.185
    } else if small {
        0.1
    } else {
        0.17
    };
    let area = if area > 0. {
        area
    } else {
        0.5 * (d.x * d.y + d.y * d.z + d.x * d.z)
    };
    let mut scale = ((0.009 / area).sqrt() * size / 0.17)
        .min(size * 1.2 / d.max_element())
        .min(0.065 / d.min_element())
        * (w.width / 0.23).clamp(0.72, 1.)
        * item.scale.unwrap_or(1.);
    if !scale.is_finite() || scale <= 0. || scale > 20. {
        return None;
    }
    let stand = if small || book || d.z > d.y * 1.2 {
        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)
    } else if d.x > d.y * 1.2 {
        Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)
    } else {
        Quat::IDENTITY
    };
    let heavy = body.heavy || body.armour == "ARM_Plate_Body";
    let (radii, yaw, pitch) = match (body.armour, body.rig, heavy) {
        ("UNI_Astarion_StarterArmor", _, _) => (
            [0.70954, 0.64648, 0.69091, 0.69824],
            [-32, -9, 7, 33],
            [1, 1, 0, 3],
        ),
        (_, HALFLING, true) => (
            [0.66199, 0.69184, 0.67517, 0.65152],
            [-54, 6, 8, 46],
            [-16, 10, -5, -10],
        ),
        (_, HALFLING, false) => (
            [0.68378, 0.63324, 0.65355, 0.63595],
            [-35, -11, 11, 38],
            [7, 11, 12, 9],
        ),
        (_, _, true) => (
            [0.75102, 0.69136, 0.69343, 0.68305],
            [-43, -15, 17, 43],
            [13, 4, -11, 3],
        ),
        _ => (
            [0.70650, 0.69429, 0.70134, 0.70563],
            [-39, -9, 8, 45],
            [1, 4, 3, 9],
        ),
    };
    let lateral = Waist::lateral(i);
    let normal = w.outward(i, body.equipped);
    let face = w.rotation
        * Quat::from_rotation_y((-yaw[i] as f32).to_radians())
        * Quat::from_rotation_x((pitch[i] as f32).to_radians());
    let q = (face * Quat::from_rotation_z(lateral * 0.16) * stand * item.rotation).normalize();
    let inner = 0.4 * ((q.conjugate() * normal) * d * scale).length();
    let radius = w.width * radii[i] + adjustment(body, &w, scroll, i);
    let waist = w.centre + w.up * (w.width * 0.45);
    let coarse = waist + normal * radius;
    let size_factor = (w.scale * (d.max_element() * scale / 0.16).sqrt()).clamp(0.67, 1.33);
    let inset = (0.003 * size_factor).min(0.35 * inner);
    let radius = radius + (body.bound)(coarse, normal, 0.014 * w.scale).min(0.004 * w.scale);
    let centre = waist + normal * (radius + inner - inset);
    let mut local = parent.inverse().compose(Pose {
        position: centre - q * (origin * scale),
        rotation: q,
    });
    modify(bone, &mut local, &mut scale);
    let original = parent.compose(local);
    // Measure from the waist outwards. A positive signed displacement
    // clears penetration; a negative one closes an air gap on a narrow rig.
    let tangent = w.up.cross(normal).normalize_or_zero();
    let inside = original.rotation.conjugate() * normal;
    let measured = mesh.and_then(|m| support_points(m, d, origin, inside, &available));
    let measured_item = measured.is_some();
    let samples = measured
        .map(|points| {
            points
                .into_iter()
                .map(|p| (p - origin) * scale)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| {
            // Approximate the inward envelope until the real mesh is ready.
            let up = original.rotation.conjugate() * w.up;
            let lift = (d * up).length() * scale * 0.31;
            let half = (d * inside).length() * scale * 0.40;
            vec![
                -inside * half,
                -inside * half + up * lift,
                -inside * half - up * lift,
            ]
        });
    let mut best = f32::INFINITY;
    let mut hits = 0;
    let mut near_hits = 0;
    let mut patch_gap = None;
    let mut patch_offset = Vec3::ZERO;
    let mut quality = Quality::Estimate;
    let mut goal = original;
    let dir = goal.rotation.conjugate() * (w.up - normal * 0.82);
    let mut pivot = (origin + d * (d * dir).normalize_or_zero() * 0.44) * scale;
    let manual = item.rotation != Quat::IDENTITY || original.rotation.dot(q).abs() < 0.99999;
    let tolerance = (2.0 * inset).max((inner * 0.5).min(0.011));
    let reach = (0.47 * w.width).min(0.09 * w.scale);
    'candidates: for (side, lift, tilt, turn) in [
        (0., 0., 0., 0.),
        (0., 0., -0.11, 0.),
        (0., 0., 0.11, 0.),
        (0., 0., 0., -0.16),
        (0., 0., 0., 0.16),
        (0.008, 0., 0., 0.),
        (-0.008, 0., 0., 0.),
        (0., 0.01, 0., 0.),
        (0., -0.01, 0., 0.),
        (0., 0., -0.22, 0.),
        (0., 0., 0.22, 0.),
        (0., 0., 0., -0.32),
        (0., 0., 0., 0.32),
    ] {
        if manual && (tilt != 0. || turn != 0.) {
            continue;
        }
        if !available() {
            break;
        }
        let shift = (tangent * side + w.up * lift) * w.scale;
        let rotation = Quat::from_axis_angle(w.up, turn)
            * Quat::from_axis_angle(tangent, tilt)
            * original.rotation;
        let middle = original.position + original.rotation * (origin * scale) + shift;
        let mut exact = Contact::new();
        let mut fallback = Contact::new();
        for &sample in &samples {
            if !available() {
                break 'candidates;
            }
            let offset = rotation * sample;
            let point = middle + offset;
            let height = offset.dot(w.up);
            let radial = (point - waist).dot(normal);
            let result = (body.surface)(
                point,
                normal,
                radius - reach - radial,
                radius + reach - radial,
            );
            if let Some(distance) = result {
                exact.include(sample, height, distance);
                continue;
            }
            // Predict a mildly curved waist only where the mesh is missing.
            let across = (point - waist).dot(tangent);
            let estimate = radius - radial - (0.5 * across * across / radius.max(0.06)).min(0.025);
            fallback.include(sample, height, estimate);
        }
        let hit = exact.highest.is_finite();
        // An isolated hit on a cuff, ornament or edge is not evidence of a
        // stable waist patch. Prefer a supported patch even if it needs tilt.
        let count = exact.count;
        let mut contact = if hit { exact } else { fallback };
        if !contact.distance.is_finite() {
            continue;
        }
        let (anchor, movement) = contact.support(inset, tolerance);
        let (near, gap) = contact.patch(movement, w.scale);
        let supported = count >= 3 && count * 3 >= samples.len() && near >= 2;
        let candidate = if supported && measured_item {
            Quality::Contact
        } else if hit {
            Quality::Partial
        } else {
            Quality::Estimate
        };
        let depth = contact.penetration - contact.distance;
        // Prefer a high attachment over one on an isolated protrusion.
        let score = depth * 0.20 + shift.length() * 0.20 + (tilt.abs() + turn.abs()) * 0.003
            - (rotation * anchor).dot(w.up) * 0.06
            + if hit { gap * 0.65 } else { 0. }
            + if supported { 0. } else { 0.015 };
        if candidate > quality || (candidate == quality && score < best) {
            best = score;
            quality = candidate;
            hits = count;
            near_hits = if hit { near } else { 0 };
            patch_gap = hit.then_some(gap);
            patch_offset = if hit {
                contact.centre(anchor, movement, rotation, normal, w.scale)
            } else {
                Vec3::ZERO
            };
            goal = Pose {
                position: middle + normal * movement - rotation * (origin * scale),
                rotation,
            };
            pivot = origin * scale + anchor;
        }
        if (!hit && body.bare)
            || (supported
                && gap < 0.002 * w.scale
                && depth < inset
                && (rotation * anchor).dot(w.up) > 0.)
        {
            break;
        }
    }
    let support = goal.position + goal.rotation * pivot;
    let gap = if hits > 0 && available() {
        (body.surface)(support, normal, -reach, reach).map(|d| -d)
    } else {
        None
    };
    if quality == Quality::Contact && !gap.is_some_and(|d| (-0.005..=0.005).contains(&d)) {
        quality = Quality::Partial;
    }
    let arm = parent.rotation.conjugate() * (goal.rotation * (origin * scale - pivot));
    Some(Mount {
        local: parent.inverse().compose(goal),
        arm,
        pivot,
        scale,
        bone,
        quality,
        gap,
        hits,
        near_hits,
        patch_gap,
        verify_surface: gap.is_some()
            && ((support - waist).dot(normal) - radius).abs()
                > (0.14 * w.width).clamp(0.022 * w.scale, 0.035 * w.scale),
        anchors: anchors(body, &w, parent, support + patch_offset),
        tune: Tuning::new(item.root, d, scale, scroll, item.grenade),
    })
}

impl Mount {
    /// Infer local influence from two observations of the same material
    /// point. Both measurements are in pelvis space, so world motion cancels.
    pub fn refine_weights(
        &mut self,
        point: Vec3,
        previous: Vec3,
        joints: &[Option<(i32, Pose)>],
        scale: f32,
    ) {
        let mut deltas = [Vec3::ZERO; 2];
        for (delta, joint) in deltas.iter_mut().zip(&self.anchors) {
            let Some(reference) = joint else {
                continue;
            };
            let Some((_, old)) = joints.iter().flatten().find(|(i, _)| *i == reference.bone) else {
                return;
            };
            let step = old.inverse().compose(reference.bind);
            *delta = step.position + step.rotation * point - point;
        }
        let prior = self
            .anchors
            .each_ref()
            .map(|a| a.as_ref().map_or(0., |b| b.weight));
        if let Some(weights) = infer_weights(deltas, previous - point, prior, scale) {
            for (joint, w) in self.anchors.iter_mut().zip(weights) {
                if let Some(j) = joint {
                    j.weight = w;
                }
            }
        }
    }
    /// Contact belongs to the pose in which the cloth was sampled. When
    /// readback is delayed, recover each driver in that same pose.
    pub fn use_capture(&mut self, joints: &[Option<(i32, Pose)>]) {
        for reference in self.anchors.iter_mut().flatten() {
            if let Some((_, bind)) = joints.iter().flatten().find(|(i, _)| *i == reference.bone) {
                reference.bind = *bind;
            }
        }
    }
    pub fn follow(&self, parent: Pose, mut bone: impl FnMut(i32) -> Option<Pose>) -> Pose {
        let point = self.local.position + self.local.rotation * self.pivot;
        let base = parent.position + parent.rotation * point;
        let mut support = base;
        let mut turn = Vec3::ZERO;
        for reference in self.anchors.iter().flatten() {
            let Some(current) = bone(reference.bone) else {
                continue;
            };
            let tracked = current.compose(reference.bind);
            let delta = tracked.position + tracked.rotation * point - base;
            let mut q = tracked.rotation * parent.rotation.conjugate();
            if q.w < 0. {
                q = -q;
            }
            // Extreme leg rotations may move a hip socket through the body.
            // Limit its local contribution without constraining world motion.
            support += delta.clamp_length_max(reference.limit) * reference.weight;
            turn += q.to_scaled_axis().clamp_length_max(0.65) * reference.weight;
        }
        let rotation = (Quat::from_scaled_axis(turn) * parent.rotation).normalize();
        Pose {
            position: support - rotation * point,
            rotation,
        }
    }
    pub fn pose(&self, parent: Pose, swing: &mut Swing, dt: f32, enabled: bool) -> Pose {
        let world = parent.compose(self.local);
        let support = Pose {
            position: world.position + world.rotation * self.pivot,
            rotation: world.rotation,
        };
        let lag = if enabled {
            swing.belt(support, parent.rotation * self.arm, dt, self.tune)
        } else {
            Quat::IDENTITY
        };
        let rotation = (lag * world.rotation).normalize();
        Pose {
            position: support.position - rotation * self.pivot,
            rotation,
        }
    }
}
/// Regularized two-variable least squares. Submillimetre jitter, still
/// poses and a stale first frame cannot establish local influence.
fn infer_weights(
    [a, b]: [Vec3; 2],
    measured: Vec3,
    prior: [f32; 2],
    scale: f32,
) -> Option<[f32; 2]> {
    let noise = 0.006 * scale;
    let lambda = noise * noise;
    if a.length_squared().max(b.length_squared()) < lambda
        || measured.length() > 0.12 * scale
        || !measured.is_finite()
    {
        return None;
    }
    let x = a.length_squared() + lambda;
    let z = b.length_squared() + lambda;
    let y = a.dot(b);
    let det = x * z - y * y;
    if !det.is_finite() || det <= 0. {
        return None;
    }
    let u = a.dot(measured) + lambda * prior[0];
    let v = b.dot(measured) + lambda * prior[1];
    let p = ((z * u - y * v) / det).clamp(0., 1.);
    let q = ((x * v - y * u) / det).clamp(0., 1.);
    let total = (p + q).max(1.);
    let next = [p / total, q / total];
    let error = |[l, r]: [f32; 2]| (a * l + b * r - measured).length();
    let residual = error(next);
    (residual <= noise && residual < error(prior)).then_some(next)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_patch_can_distinguish_hip_from_spine_and_reject_unrelated_motion() {
        let motion = [Vec3::X * 0.04, Vec3::Y * 0.025];
        let prior = [0.45, 0.4];
        let point = motion[0] * 0.1 + motion[1] * 0.8;
        let [l, r] = infer_weights(motion, point, prior, 1.).unwrap();
        assert!((l - 0.1).abs() < 0.03 && (r - 0.8).abs() < 0.03);
        assert!(infer_weights(motion, point + Vec3::Z * 0.04, prior, 1.).is_none());
        assert!(infer_weights([Vec3::ZERO; 2], point, prior, 1.).is_none());
    }
    #[test]
    fn a_lone_tip_and_a_fitted_face_do_not_have_the_same_contact_quality() {
        let mut tip = Contact::new();
        let mut face = Contact::new();
        for i in 0..16 {
            let p = Vec3::X * i as f32 * 0.001;
            tip.include(p, 0., if i == 0 { 0. } else { -0.035 });
            face.include(p, 0., if i < 4 { 0. } else { -0.035 });
        }
        let (tip_count, gap) = tip.patch(-0.002, 1.);
        assert_eq!(tip_count, 1);
        assert!(gap > 0.02);
        assert_eq!(face.patch(-0.002, 1.), (4, 0.));
    }
    #[test]
    fn pivot_stays_on_the_cloth_when_a_seam_blocks_the_upper_contact() {
        let mut contact = Contact::new();
        contact.include(Vec3::Y * 0.06, 0.06, -0.02);
        contact.include(Vec3::NEG_Y * 0.04, -0.04, -0.01);
        let (anchor, shift) = contact.support(0.003, 0.009);
        assert!(anchor.y < 0.);
        assert!((shift + 0.013).abs() < 1e-6);
        let (anchor, shift) = contact.support(0.003, 0.014);
        assert!(anchor.y > 0.);
        assert!((shift + 0.023).abs() < 1e-6);
    }
}
