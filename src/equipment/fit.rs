//! A bounded ray index for the current garments. Local geometry can be
//! shared, while world-space anchors and contact directions belong to one rig.
use crate::{
    engine::{
        Bounds, Pose, Transform,
        actor::Wearer,
        weapons::{Layer, Loadout},
    },
    geometry::{Anchors, Geometry, Mesh, Sample},
};
use glam::Vec3;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

/// Each pass has a fixed deadline. Arrival of a GPU ticket never resets
/// this clock. Reserve the final three milliseconds for committing poses.
#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub start: Instant,
    pub deadline: Instant,
}
impl Budget {
    pub fn begin(start: Instant) -> Self {
        Self {
            start,
            deadline: start + Duration::from_millis(300),
        }
    }
    #[cfg(test)]
    pub fn new() -> Self {
        Self::begin(Instant::now())
    }
    pub fn available(&self) -> bool {
        self.available_at(Instant::now())
    }
    pub fn available_at(&self, now: Instant) -> bool {
        self.deadline.saturating_duration_since(now) > Duration::from_millis(3)
    }
}
use ve_fit::contact::{Hit, Tree};
#[cfg(test)]
pub(super) fn support_points(
    mesh: &Mesh,
    bounds: Bounds,
    normal: Vec3,
    budget: &Budget,
) -> Option<Vec<Vec3>> {
    ve_fit::support_points(mesh, bounds.extent(), bounds.centre(), normal, || {
        budget.available()
    })
}
/// A simulated cloth mesh is expressed in the visual's root space at
/// capture time. The root can stay still while the hips and chest move
/// half a metre. Keep a local reference for each of the two fit regions.
#[derive(Clone, Copy)]
struct Reference(Option<Pose>);
impl Reference {
    fn capture(anchor: Option<Pose>, world: Transform) -> Self {
        Self(anchor.map(|p| {
            let mut offset = p.inverse().compose(world.pose());
            offset.position /= world.scale.y;
            offset
        }))
    }
    fn follow(self, anchor: Option<Pose>, world: Transform) -> Transform {
        let (Some(mut offset), Some(anchor)) = (self.0, anchor) else {
            return world;
        };
        offset.position *= world.scale.y;
        let pose = anchor.compose(offset);
        Transform {
            q: pose.rotation,
            position: pose.position,
            ..world
        }
    }
}
#[derive(Default)]
pub(super) struct Surfaces(HashMap<u64, Arc<Tree>>);
impl Surfaces {
    fn get(
        &mut self,
        Sample {
            serial: key,
            mesh,
            capture,
            previous,
        }: Sample,
        world: Transform,
        bounds: Bounds,
        body: &Body,
        budget: &Budget,
    ) -> Option<Garment> {
        let waist = body
            .bone("Pelvis_M")
            .or_else(|| body.bone("Root_M"))
            .map(|(_, p)| p);
        let back = body
            .bone("Spine2_M")
            .or_else(|| body.bone("Spine1_M"))
            .map(|(_, p)| p);
        if self.0.len() >= 24 && !self.0.contains_key(&key) {
            self.0.retain(|_, t| Arc::strong_count(&t.mesh) > 1);
            if self.0.len() >= 24
                && let Some(old) = self.0.keys().next().copied()
            {
                self.0.remove(&old);
            }
        }
        let surface = match self.0.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => {
                if !Arc::ptr_eq(&e.get().mesh, &mesh) {
                    return None;
                }
                e.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(Arc::new(Tree::build(mesh, &|| budget.available())?))
            }
        };
        // Cache only local triangles. Evicting or rebuilding the index must
        // not rebase old cloth on the pose of whichever actor queries it.
        Some(Garment {
            slot: None,
            previous: previous.map(|(mesh, pose)| {
                Box::new(Previous {
                    mesh,
                    drivers: pose.anchors.drivers,
                    world: Reference::capture(pose.anchors.waist, pose.root).follow(waist, world),
                })
            }),
            drivers: capture.anchors.drivers,
            world: Reference::capture(capture.anchors.waist, capture.root).follow(waist, world),
            back: Reference::capture(capture.anchors.back, capture.root).follow(back, world),
            tree: Some(surface.clone()),
            bounds,
        })
    }
}

struct Previous {
    mesh: Mesh,
    drivers: [Option<(i32, Pose)>; 3],
    world: Transform,
}
struct Garment {
    previous: Option<Box<Previous>>,
    slot: Option<u8>,
    drivers: [Option<(i32, Pose)>; 3],
    world: Transform,
    back: Transform,
    tree: Option<Arc<Tree>>,
    bounds: Bounds,
}
impl Garment {
    /// Some animated streams describe the torso about the model origin,
    /// even in a pose that has moved the pelvis inside that model. Locate
    /// its cross section from inside out. Both walls must belong to the
    /// same garment. Never infer a translation from a single plate.
    fn waist_offset(&self, w: &ve_fit::belt::Waist, centre: Vec3) -> Option<Vec3> {
        let width = w.width;
        let section = |from: Vec3, axis: Vec3| {
            // The index returns the farthest intersection. Use a reversed
            // half-ray to get the nearest wall on each side, before sleeves.
            let a = self.surface(from, axis, -1.35 * width, 0.)?;
            let b = -self.surface(from, -axis, -1.35 * width, 0.)?;
            let radius = (b - a) * 0.5;
            (0.30 * width..=1.15 * width)
                .contains(&radius)
                .then_some((a + b) * 0.5)
        };
        let sample = |lift: f32| {
            let p = centre + w.up * (lift * width);
            let z = section(p, w.front)?;
            let x = section(p + w.front * z, w.left)?;
            let z = section(p + w.left * x, w.front)?;
            let offset = w.front * z + w.left * x;
            (offset.length() < 0.46 * width).then_some(offset)
        };
        let mid = sample(0.)?;
        let mut sum = mid;
        let mut count = 1.;
        for lift in [-0.14, 0.14] {
            if let Some(v) = sample(lift)
                && v.distance(mid) < 0.12 * width
            {
                sum += v;
                count += 1.;
            }
        }
        let mean: Vec3 = sum / count;
        (count > 1. && mean.length() > 0.075 * width).then_some(mean)
    }
    // Keep the direction unnormalised after the inverse transform. Its
    // parameter is a signed distance in world metres, even for scaled parts.
    fn surface(&self, point: Vec3, normal: Vec3, near: f32, far: f32) -> Option<f32> {
        self.project(self.world, point, normal, near, far)
            .map(|h| h.distance)
    }
    fn project(
        &self,
        world: Transform,
        point: Vec3,
        normal: Vec3,
        near: f32,
        far: f32,
    ) -> Option<Hit> {
        let tree = self.tree.as_ref()?;
        let q = world.q.conjugate();
        let from = (q * (point - world.position)) / world.scale;
        let dir = (q * normal) / world.scale;
        tree.hit(from, dir, near, far)
    }
    fn exit(&self, point: Vec3, normal: Vec3) -> f32 {
        if self.tree.is_some() {
            return self.surface(point, normal, 0., 0.12).unwrap_or(0.);
        }
        let b = self.bounds;
        if !point.cmpge(b.lo).all() || !point.cmple(b.hi).all() {
            return 0.;
        }
        let mut best = 0.12f32;
        for i in 0..3 {
            if normal[i].abs() < 1e-6 {
                continue;
            }
            let side = if normal[i] > 0. { b.hi[i] } else { b.lo[i] };
            best = best.min((side - point[i]) / normal[i]);
        }
        best.clamp(0., 0.018)
    }
}
#[derive(Default)]
pub(super) struct Body {
    waist_offset: Vec3,
    pub rig: String,
    pub form: String,
    pub visual: String,
    pub race: String,
    pub armour: String,
    pub heavy: bool,
    pub equipped: bool,
    pub scale: f32,
    pub front: Vec3,
    pub width: f32,
    pub padded: bool,
    pub civilian: bool,
    pub hip_guard: bool,
    pub waist_pending: bool,
    bones: HashMap<String, (i32, Pose)>,
    garments: Vec<Garment>,
}
impl Body {
    pub fn read(gear: Loadout<'_>, geo: &Geometry, cache: &mut Surfaces, budget: &Budget) -> Self {
        let Some(outfit) = gear.outfit(geo, |key| {
            key.starts_with("Dummy_Sheath_")
                || key.starts_with("Spine")
                || key.starts_with("Hip_")
                || key.starts_with("Shoulder_")
                || key.starts_with("UpperArm_")
                || key.starts_with("UpperLeg_")
                || key.starts_with("Thigh_")
                || matches!(key, "Root_M" | "Pelvis_M" | "Hips_M" | "Hips" | "Pelvis")
        }) else {
            return Self::default();
        };
        let mut body = Self {
            rig: outfit.rig,
            visual: outfit.root.resource,
            scale: outfit.scale,
            race: outfit.race,
            form: outfit.form,
            front: outfit.front,
            width: outfit.width,
            bones: outfit.bones,
            waist_pending: outfit.waiting,
            ..Self::default()
        };
        if let Some(garment) = outfit
            .root
            .sample
            .and_then(|s| cache.get(s, outfit.root.transform, outfit.root.bounds, &body, budget))
        {
            body.garments.push(garment)
        }
        if !outfit.wardrobe {
            return body;
        }
        if let Some((armour, heavy)) = outfit.armour {
            body.equipped = true;
            body.armour = armour;
            body.heavy = heavy;
        }
        for Layer {
            slot,
            resource,
            transform,
            bounds,
            sample,
        } in outfit.garments
        {
            match resource.as_str() {
                "f0d258d2-e455-8c1e-cd8d-90e32862c559" | "cac61a0c-d379-6194-82f5-1b3295852ef5" => {
                    body.padded = true
                }
                "40e0be45-8b8e-008c-1c85-22606b1c6774" => body.civilian = true,
                "6250923c-266b-3025-b85b-4892c32d60be" => body.hip_guard = true,
                _ => {}
            }
            let garment = sample.and_then(|s| cache.get(s, transform, bounds, &body, budget));
            // Skin alone may give a convincing contact before outer layers arrive.
            body.waist_pending |= slot == Some(1) && garment.is_none();
            let mut garment = garment.unwrap_or(Garment {
                slot,
                previous: None,
                drivers: [None; 3],
                world: transform,
                back: transform,
                tree: None,
                bounds,
            });
            garment.slot = slot;
            body.garments.push(garment)
        }
        #[cfg(feature = "fx-trace")]
        let h = gear.handle();
        if budget.available()
            && let Some(waist) = super::belt::waist(&body)
            && let Some((_, root)) = body.bone("Root_M").or_else(|| body.bone("Pelvis_M"))
        {
            let height = (waist.centre - root.position).dot(waist.up) + waist.width * 0.45;
            let centre = root.position + waist.up * height;
            body.waist_offset = body
                .garments
                .iter()
                .filter(|g| g.slot == Some(1) || g.slot.is_none() && !body.equipped)
                .find_map(|g| g.waist_offset(&waist, centre))
                .unwrap_or_default();
            #[cfg(feature = "fx-trace")]
            if body.waist_offset != Vec3::ZERO {
                crate::log(format!(
                    "Belt register actor={h:x} front_mm={:.2} left_mm={:.2}",
                    body.waist_offset.dot(waist.front) * 1000.,
                    body.waist_offset.dot(waist.left) * 1000.
                ));
            }
        }
        body
    }
    pub fn anchor_indices(&self) -> AnchorIndices {
        AnchorIndices {
            drivers: ve_fit::belt::DRIVERS
                .map(|names| names.iter().find_map(|n| self.bone(n).map(|b| b.0))),
            waist: self
                .bone("Pelvis_M")
                .or_else(|| self.bone("Root_M"))
                .map(|b| b.0),
            back: self
                .bone("Spine2_M")
                .or_else(|| self.bone("Spine1_M"))
                .map(|b| b.0),
        }
    }
    pub fn bone(&self, name: &str) -> Option<(i32, Pose)> {
        self.bones.get(name).copied()
    }
    pub(super) fn label(&self, bone: i32) -> Option<&str> {
        self.bones
            .iter()
            .find_map(|(name, &(index, _))| (index == bone).then_some(name.as_str()))
    }
    pub fn pose(&self, bone: i32) -> Option<Pose> {
        self.bones
            .values()
            .find_map(|&(index, pose)| (index == bone).then_some(pose))
    }
    #[cfg(test)]
    pub fn set_bone(&mut self, name: &str, bone: i32, pose: Pose) {
        self.bones.insert(name.into(), (bone, pose));
    }
    pub fn normal(&self) -> Vec3 {
        self.bone("Dummy_Sheath_Shield")
            .map(|(_, p)| p.rotation * Vec3::NEG_Y)
            .or_else(|| {
                self.bone("Dummy_Sheath_Ranged")
                    .map(|(_, p)| p.rotation * Vec3::Y)
            })
            .unwrap_or(-self.front)
    }
    pub fn bare(&self) -> bool {
        self.garments.is_empty()
    }
    /// Follow the outermost triangle in a local band about the predicted
    /// torso surface. Limiting the band avoids picking up the opposite side.
    pub fn surface(&self, point: Vec3, normal: Vec3, near: f32, far: f32) -> Option<f32> {
        self.garments
            .iter()
            .filter_map(|p| p.surface(point, normal, near, far))
            .max_by(f32::total_cmp)
    }
    fn waist_layer(&self, point: Vec3, normal: Vec3, near: f32, far: f32) -> Option<f32> {
        if !self.equipped {
            return self.surface(point, normal, near, far);
        }
        let mut outer = f32::NEG_INFINITY;
        let mut torso = f32::NEG_INFINITY;
        for part in &self.garments {
            if let Some(d) = part.surface(point, normal, near, far) {
                outer = outer.max(d);
                if part.slot == Some(1) {
                    torso = torso.max(d);
                }
            }
        }
        // An arm crossing the front may cover all three neighbourhood
        // rays. A detached outer layer must not win over a known chest
        // garment. Keep nearby overlapping trims and actual armour plates.
        if torso.is_finite() && outer - torso > 0.025 * self.scale {
            Some(torso)
        } else {
            outer.is_finite().then_some(outer)
        }
    }
    /// A raised seam is a valid attachment. A disconnected detail several
    /// centimetres in front of both neighbours is not part of the waist.
    pub fn hip_surface(&self, point: Vec3, normal: Vec3, near: f32, far: f32) -> Option<f32> {
        let point = point + self.waist_offset;
        let hit = self.waist_layer(point, normal, near, far)?;
        let up = self
            .bone("Spine1_M")
            .zip(self.bone("Pelvis_M").or_else(|| self.bone("Root_M")))
            .map_or(Vec3::Y, |((_, spine), (_, root))| {
                spine.position - root.position
            });
        let side = up.cross(normal).normalize_or_zero() * self.scale;
        let step = 0.025 * self.scale;
        if hit - near > step
            && let Some(inner) = self.waist_layer(point, normal, near, hit - step)
        {
            // A sleeve can be part of the same draw as the chest. Check
            // both a narrow detail and a forearm-width patch. Require an
            // uninterrupted inner surface on either side of the occluder.
            for width in [0.018, 0.065] {
                let adjacent = |p| {
                    self.waist_layer(p, normal, near, far)
                        .is_some_and(|d| d + step < hit && (d - inner).abs() < step)
                };
                if adjacent(point - side * width) && adjacent(point + side * width) {
                    return Some(inner);
                }
            }
        }
        Some(hit)
    }
    pub fn back_surface(&self, point: Vec3, normal: Vec3, near: f32, far: f32) -> Option<f32> {
        self.garments
            .iter()
            .filter_map(|p| {
                p.project(p.back, point, normal, near, far)
                    .map(|h| h.distance)
            })
            .max_by(f32::total_cmp)
    }
    pub fn bind_contact(&self, mount: &mut ve_fit::belt::Mount, normal: Vec3) {
        let (Some(gap), Some(parent)) = (mount.gap, self.pose(mount.bone)) else {
            return;
        };
        // A corrected initial sample may now agree perfectly with the
        // predicted radius. Still verify the source after streaming settles.
        mount.verify_surface |= self.waist_offset != Vec3::ZERO;
        let pose = parent.compose(mount.local);
        let anchor = pose.position + pose.rotation * mount.pivot + self.waist_offset;
        // Use only the layer that supplied this exact attachment. A newer
        // skin mesh can be present alongside older armour in the same frame.
        if let Some((g, hit)) = self.garments.iter().find_map(|g| {
            g.project(g.world, anchor, normal, -gap - 0.0001, -gap + 0.0001)
                .map(|h| (g, h))
        }) {
            mount.use_capture(&g.drivers);
            if let Some(old) = &g.previous
                && let Some(p) = hit.position(&old.mesh)
            {
                let previous = old.world.position + old.world.q * (old.world.scale * p);
                let local = |p: Vec3| {
                    parent.rotation.conjugate() * (p - self.waist_offset - parent.position)
                };
                mount.refine_weights(
                    local(anchor + hit.distance * normal),
                    local(previous),
                    &old.drivers,
                    self.scale,
                );
            }
        }
    }

    #[cfg(feature = "fx-trace")]
    pub fn layer_depths(&self, point: Vec3, normal: Vec3) -> Vec<(Option<u8>, f32)> {
        let point = point + self.waist_offset;
        self.garments
            .iter()
            .filter_map(|g| {
                g.surface(point, normal, -0.12, 0.12)
                    .map(|d| (g.slot, d * 1000.))
            })
            .collect()
    }

    /// A loose animated AABB is only a constraint on the rough estimate.
    /// Never push a small prop out to the edge of an outstretched arm.
    pub fn bound(&self, point: Vec3, normal: Vec3, tolerance: f32) -> f32 {
        let inv = normal.map(|x| {
            if x.abs() < 1e-9 {
                1e9f32.copysign(x)
            } else {
                x.recip()
            }
        });
        self.garments
            .iter()
            .filter_map(|g| {
                let a = (g.bounds.lo - point) * inv;
                let b = (g.bounds.hi - point) * inv;
                let exit = a.max(b).min_element();
                (exit >= a.min(b).max_element() && exit.abs() <= tolerance).then_some(exit)
            })
            .max_by(f32::total_cmp)
            .unwrap_or(0.)
    }

    #[cfg(test)]
    pub fn add_mesh(&mut self, mesh: Mesh) {
        self.garments.push(Garment {
            slot: None,
            previous: None,
            drivers: [None; 3],
            world: Transform::default(),
            back: Transform::default(),
            tree: Some(Arc::new(Tree::build(mesh, &|| true).unwrap())),
            bounds: Bounds::default(),
        });
    }
    /// A timeout is never treated as proof of zero penetration.
    pub fn clearance(&self, samples: &[Vec3], normal: Vec3, budget: &Budget) -> Option<f32> {
        let mut best = 0f32;
        for part in &self.garments {
            if !budget.available() {
                return None;
            }
            for (i, &point) in samples.iter().enumerate() {
                if i % 8 == 0 && !budget.available() {
                    return None;
                }
                best = best.max(part.exit(point, normal));
            }
        }
        Some(best)
    }
}
#[derive(Default, Clone, Copy)]
pub(super) struct AnchorIndices {
    waist: Option<i32>,
    back: Option<i32>,
    drivers: [Option<i32>; 3],
}
impl AnchorIndices {
    pub fn sample(self, v: Wearer<'_>) -> Anchors {
        let waist = self.waist.and_then(|i| v.bone(i));
        Anchors {
            waist,
            back: self.back.and_then(|i| v.bone(i)),
            drivers: self.drivers.map(|index| {
                let i = index?;
                Some((i, v.bone(i)?.inverse().compose(waist?)))
            }),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Capture;
    #[test]
    fn a_displaced_closed_torso_recovers_its_width_and_a_plate_is_left_alone() {
        let waist = ve_fit::belt::Waist {
            centre: Vec3::ZERO,
            up: Vec3::Y,
            left: Vec3::X,
            front: Vec3::Z,
            rotation: glam::Quat::IDENTITY,
            width: 0.194,
            scale: 1.,
        };
        let box_walls = |delta: Vec3| {
            let mut faces = Vec::new();
            for sign in [-1., 1.] {
                for (normal, tangent) in [
                    (Vec3::X * 0.134, Vec3::Z * 0.107),
                    (Vec3::Z * 0.107, Vec3::X * 0.134),
                ] {
                    let centre = delta + normal * sign;
                    let a = centre - tangent;
                    let b = centre + tangent;
                    faces.push([a - Vec3::Y, b - Vec3::Y, a + Vec3::Y]);
                    faces.push([b - Vec3::Y, b + Vec3::Y, a + Vec3::Y]);
                }
            }
            faces
        };
        for delta in [Vec3::Z * 0.036, Vec3::new(-0.043, 0., 0.007)] {
            let mut body = Body {
                scale: 1.,
                ..Body::default()
            };
            let mut faces = box_walls(delta);
            // A disconnected sleeve lies beyond the side of the torso.
            faces.extend(box_walls(delta + Vec3::X * 0.31));
            body.add_mesh(Arc::new(faces));
            let g = &body.garments[0];
            let offset = g.waist_offset(&waist, Vec3::ZERO).unwrap();
            assert!(offset.distance(delta) < 1e-5);
            body.waist_offset = offset;
            let d = body.hip_surface(Vec3::ZERO, Vec3::Z, 0.04, 0.25).unwrap();
            assert!((d - 0.107).abs() < 1e-5);
        }
        let mut body = Body::default();
        let mut front = box_walls(Vec3::Z * 0.036);
        front.drain(..6);
        body.add_mesh(Arc::new(front));
        assert!(body.garments[0].waist_offset(&waist, Vec3::ZERO).is_none());
        body.add_mesh(Arc::new(box_walls(Vec3::Z * 0.005)));
        assert!(body.garments[1].waist_offset(&waist, Vec3::ZERO).is_none());
    }
    #[test]
    fn a_hand_covering_the_entire_probe_area_cannot_become_the_belt() {
        let plane = |z| {
            Arc::new(vec![[
                Vec3::new(-0.10, -0.06, z),
                Vec3::new(0.10, -0.06, z),
                Vec3::new(0., 0.08, z),
            ]])
        };
        let mut b = Body {
            scale: 1.,
            equipped: true,
            ..Body::default()
        };
        b.add_mesh(plane(-0.02));
        b.garments[0].slot = Some(1);
        b.add_mesh(plane(0.04));
        assert!((b.hip_surface(Vec3::ZERO, Vec3::Z, -0.09, 0.09).unwrap() + 0.02).abs() < 1e-6);
        b.garments[1].slot = Some(1);
        assert!((b.hip_surface(Vec3::ZERO, Vec3::Z, -0.09, 0.09).unwrap() - 0.04).abs() < 1e-6);
        // The same slot can contain a sleeve. A continuous chest layer
        // behind the entire cuff distinguishes this case from a plate.
        let mut inner = plane(-0.02);
        for vertex in &mut Arc::get_mut(&mut inner).unwrap()[0] {
            vertex.x *= 2.;
        }
        b.add_mesh(inner);
        b.garments[2].slot = Some(1);
        assert!((b.hip_surface(Vec3::ZERO, Vec3::Z, -0.09, 0.09).unwrap() + 0.02).abs() < 1e-6);
    }
    #[test]
    fn detached_detail_cannot_displace_the_waist() {
        let plane = |z, width: f32| {
            [
                Vec3::new(-width, -0.1, z),
                Vec3::new(width, -0.1, z),
                Vec3::new(0., 0.2, z),
            ]
        };
        let mut b = Body {
            scale: 1.,
            ..Body::default()
        };
        b.add_mesh(Arc::new(vec![plane(0.01, 0.1), plane(0.06, 0.01)]));
        assert!((b.surface(Vec3::ZERO, Vec3::Z, -0.1, 0.1).unwrap() - 0.06).abs() < 1e-6);
        assert!((b.hip_surface(Vec3::ZERO, Vec3::Z, -0.1, 0.1).unwrap() - 0.01).abs() < 1e-6);
        b.add_mesh(Arc::new(vec![plane(0.02, 0.01)]));
        assert!((b.hip_surface(Vec3::ZERO, Vec3::Z, -0.1, 0.1).unwrap() - 0.02).abs() < 1e-6);
    }
    #[test]
    fn late_decode_uses_the_pose_sampled_at_submission_even_after_index_eviction() {
        let mut b = Body::default();
        let mut index = Surfaces::default();
        let mesh = Arc::new(vec![[Vec3::ZERO, Vec3::Y, Vec3::X]]);
        let bind = Pose {
            position: Vec3::Y,
            ..Pose::default()
        };
        let capture = Capture {
            anchors: Anchors {
                waist: Some(bind),
                back: None,
                drivers: [None; 3],
            },
            root: Transform::default(),
        };
        for offset in [0.12, 0.32] {
            index.0.clear();
            let actual = Pose {
                position: bind.position + Vec3::Z * offset,
                ..bind
            };
            b.set_bone("Pelvis_M", 1, actual);
            let g = index
                .get(
                    Sample {
                        serial: 1,
                        mesh: mesh.clone(),
                        capture,
                        previous: None,
                    },
                    Transform::default(),
                    Bounds::default(),
                    &b,
                    &Budget::new(),
                )
                .unwrap();
            let hit = g.surface(Vec3::splat(0.01), Vec3::Z, -1., 1.).unwrap();
            assert!((hit - (offset - 0.01)).abs() < 1e-6);
        }
    }
    #[test]
    fn surface_indices_require_both_generation_and_mesh_and_a_live_build_budget() {
        let mut index = Surfaces::default();
        let body = Body::default();
        let triangles = Arc::new(vec![[Vec3::ZERO, Vec3::Y, Vec3::X]]);
        let replaced = Arc::new((*triangles).clone());
        let mut sample = |serial, mesh: &Mesh, budget: &Budget| {
            index
                .get(
                    Sample {
                        serial,
                        mesh: mesh.clone(),
                        capture: Capture::default(),
                        previous: None,
                    },
                    Transform::default(),
                    Bounds::default(),
                    &body,
                    budget,
                )?
                .tree
        };
        let first = sample(1, &triangles, &Budget::new()).unwrap();
        for _ in 0..360 {
            assert!(Arc::ptr_eq(
                &first,
                &sample(1, &triangles, &Budget::new()).unwrap()
            ));
        }
        assert!(sample(1, &replaced, &Budget::new()).is_none());
        let expired = Budget::begin(Instant::now() - Duration::from_secs(1));
        assert!(sample(2, &replaced, &expired).is_none());
        let fresh = sample(2, &replaced, &Budget::new()).unwrap();
        assert!(!Arc::ptr_eq(&first, &fresh));
        assert!(Arc::ptr_eq(&fresh.mesh, &replaced));
    }
    #[test]
    fn support_uses_inner_face_without_filling_holes() {
        let upper = [
            Vec3::new(0., 1., 0.2),
            Vec3::new(-1., -1., 0.2),
            Vec3::new(1., -1., 0.2),
        ];
        let lower = upper.map(|p| p - Vec3::Z * 0.4);
        let mesh = Arc::new(vec![upper, lower]);
        let bounds = Bounds {
            lo: Vec3::splat(-1.),
            hi: Vec3::ONE,
        };
        let points = support_points(&mesh, bounds, Vec3::Z, &Budget::new()).unwrap();
        assert_eq!(points.len(), 3);
        assert!(points.iter().all(|p| lower.contains(p)));
        let expired = Budget::begin(Instant::now() - Duration::from_secs(1));
        assert!(support_points(&mesh, bounds, Vec3::Z, &expired).is_none());
    }
    #[test]
    fn captured_cloth_follows_the_waist_when_the_visual_root_stays_put() {
        let world = Transform {
            position: Vec3::new(157.972, 58.787, -235.646),
            q: glam::Quat::from_rotation_y(1.81),
            scale: Vec3::splat(0.9),
        };
        let standing = Pose {
            position: Vec3::new(157.932, 59.820, -235.684),
            rotation: glam::Quat::from_rotation_z(1.47),
        };
        let crouching = Pose {
            position: Vec3::new(158.071, 59.244, -235.628),
            rotation: glam::Quat::from_rotation_z(1.47) * glam::Quat::from_rotation_y(0.45),
        };
        let reference = Reference::capture(Some(standing), world);
        let carried = reference.follow(Some(crouching), world);
        let offset = Vec3::new(0.0, 0.08, 0.12);
        let imported = world.pose().inverse().compose(standing).compose(Pose {
            position: offset,
            ..Pose::default()
        });
        let contact = carried.pose().compose(imported).position;
        assert!(contact.distance(crouching.position + crouching.rotation * offset) < 1e-4);
    }
    #[test]
    fn contact_distances_remain_in_world_metres_after_scaling() {
        let mesh = Arc::new(vec![[
            Vec3::new(-1., -1., 0.02),
            Vec3::new(1., -1., 0.02),
            Vec3::new(0., 1., 0.02),
        ]]);
        let world = Transform {
            position: Vec3::new(30., 0.9, -5.),
            q: glam::Quat::from_rotation_y(0.4),
            scale: Vec3::new(1.5, 1., 0.8),
        };
        let garment = Garment {
            previous: None,
            slot: None,
            drivers: [None; 3],
            world,
            back: world,
            tree: Some(Arc::new(Tree::build(mesh, &|| true).unwrap())),
            bounds: Bounds::default(),
        };
        let normal = world.q * Vec3::Z;
        for distance in [-0.01, 0.034] {
            let point = world.position + normal * distance;
            let d = garment.surface(point, normal, -0.05, 0.05).unwrap();
            assert!((d - (0.016 - distance)).abs() < 1e-5);
        }
    }
    #[test]
    fn takes_last_triangle_and_respects_holes() {
        let mut faces = Vec::new();
        for i in 1..=64 {
            let x = i as f32 * 0.001;
            faces.push([
                Vec3::new(x, -1., -1.),
                Vec3::new(x, 1., -1.),
                Vec3::new(x, 0., 1.),
            ]);
        }
        let tree = Tree::build(Arc::new(faces), &|| true).unwrap();
        let part = Garment {
            previous: None,
            slot: None,
            drivers: [None; 3],
            world: Transform::default(),
            back: Transform::default(),
            tree: Some(Arc::new(tree)),
            bounds: Bounds::default(),
        };
        assert!((part.exit(Vec3::ZERO, Vec3::X) - 0.064).abs() < 1e-5);
        assert_eq!(part.exit(Vec3::Y * 2., Vec3::X), 0.);
        let p = Vec3::X * 0.102;
        assert!((part.surface(p, Vec3::X, -0.06, 0.04).unwrap() + 0.038).abs() < 1e-5);
        assert!(part.surface(p, Vec3::X, -0.02, 0.04).is_none());
        assert!(
            part.surface(p + 2. * Vec3::Y, Vec3::X, -0.06, 0.04)
                .is_none()
        );
    }
}
