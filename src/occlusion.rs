#![forbid(unsafe_code)]
//! Contact between a character's own stowed pieces. Project the front
//! surface into shield-local space. Empty cells (holes) do not push other
//! equipment and the correction is never applied to a hand socket.
pub(crate) mod clipping;
use crate::{
    engine::{Handle, Transform, World, weapons::Stowed},
    geometry::{Geometry, Mesh},
    runtime::{Live, Subject},
};
use glam::{Quat, Vec2, Vec3};
use std::{collections::HashMap, sync::Arc, time::Instant};

/// Collision and clipping consume the same samples, in the same order.
/// Keep the party together and visit each shield before its neighbours.
#[derive(Default)]
pub(crate) struct Scene {
    parts: Vec<Stowed>,
    outfit: Option<(u64, u64)>,
}

fn priority(member: bool, actor: Handle, slot: u8) -> (bool, Handle, u8) {
    (
        !member,
        actor,
        match slot {
            1 => 0,
            2 => 1,
            0 => 2,
            _ => 3,
        },
    )
}

impl Scene {
    pub fn begin(&mut self) {
        self.parts.clear();
        self.outfit = None;
    }
    pub fn begin_actor(
        &mut self,
        outfit: Option<(u64, u64)>,
        subject: Option<&Subject>,
        frame: u64,
    ) {
        self.outfit = outfit.filter(|_| subject.is_some_and(|s| !s.natural && s.current(frame)));
    }
    pub fn collect(&mut self, sample: impl FnOnce((u64, u64)) -> Option<Stowed>) {
        if let Some(part) = self.outfit.and_then(sample) {
            self.parts.push(part)
        }
    }
    pub fn finish(&mut self) {
        self.parts
            .sort_by_key(|p| priority(p.member, p.actor(), p.slot()));
    }
    pub fn groups(&self) -> impl Iterator<Item = &[Stowed]> {
        self.parts
            .chunk_by(|a, b| a.same_actor(b))
            .filter(|parts| parts.iter().any(|p| p.shield))
    }
}

const SIDE: usize = 96;
struct Cover {
    mesh: Mesh,
    orientation: Quat,
    min: Vec2,
    scale: Vec2,
    depth: Vec<f32>,
}
impl Cover {
    fn build(mesh: Mesh, axis: Vec3) -> Option<Self> {
        if mesh.is_empty() || mesh.len() > 16384 || !axis.is_normalized() {
            return None;
        }
        let orientation = Quat::from_rotation_arc(axis, Vec3::Z);
        let (mut min, mut max) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        for &p in mesh.iter().flatten() {
            let v = (orientation * p).truncate();
            min = min.min(v);
            max = max.max(v);
        }
        let span = max - min;
        if !span.is_finite() || span.min_element() < 0.01 {
            return None;
        }
        let scale = Vec2::splat((SIDE - 1) as f32) / span;
        let mut depth = vec![f32::NEG_INFINITY; SIDE * SIDE];
        for tri in mesh.iter() {
            let [a, b, c] = tri.map(|p| {
                let v = orientation * p;
                ((v.truncate() - min) * scale).extend(v.z)
            });
            let e = b - a;
            let f = c - a;
            let area = e.truncate().perp_dot(f.truncate());
            if area.abs() < 1e-6 {
                continue;
            }
            let lo = a.min(b).min(c).floor().max(Vec3::ZERO);
            let hi = a.max(b).max(c).ceil().min(Vec3::splat((SIDE - 1) as f32));
            for y in lo.y as usize..=hi.y as usize {
                for x in lo.x as usize..=hi.x as usize {
                    let p = Vec2::new(x as f32, y as f32) - a.truncate();
                    let u = p.perp_dot(f.truncate()) / area;
                    let v = e.truncate().perp_dot(p) / area;
                    if u >= 0. && v >= 0. && u + v <= 1. {
                        let z = &mut depth[y * SIDE + x];
                        *z = z.max(a.z + u * e.z + v * f.z);
                    }
                }
            }
        }
        Some(Self {
            mesh,
            orientation,
            min,
            scale,
            depth,
        })
    }
    fn gap(&self, p: Vec3) -> f32 {
        let p = self.orientation * p;
        let uv = ((p.truncate() - self.min) * self.scale).round();
        if uv.min_element() < 0. || uv.max_element() >= SIDE as f32 {
            return 0.;
        }
        let z = self.depth[uv.y as usize * SIDE + uv.x as usize];
        if z.is_finite() { p.z - z + 0.0005 } else { 0. }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct SurfaceId {
    attachment: u64,
    generation: u64,
}
struct Neighbour {
    id: SurfaceId,
    model: Transform,
    mesh: Mesh,
}

#[derive(Default)]
struct Contact {
    cover: Option<Cover>,
    outfit: Option<(u64, u64)>,
    neighbours: Vec<SurfaceId>,
    distance: f32,
    last: u64,
}
impl Contact {
    fn refresh(&mut self, outfit: (u64, u64), neighbours: impl Iterator<Item = SurfaceId> + Clone) {
        if self.outfit != Some(outfit) || self.neighbours.iter().copied().ne(neighbours.clone()) {
            self.distance = 0.;
            self.outfit = Some(outfit);
            self.neighbours.clear();
            self.neighbours.extend(neighbours);
        }
    }
}
#[derive(Default)]
pub struct Shields {
    owners: HashMap<u64, Contact>,
    scratch: Vec<Neighbour>,
    last: Option<Instant>,
}
impl Shields {
    pub fn update(&mut self, w: World, live: &Live, geometry: &Geometry, scene: &Scene) {
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0.016, |last| now.duration_since(last).as_secs_f32())
            .min(0.1);
        for parts in scene.groups() {
            for shield in parts.iter().filter(|p| p.shield) {
                if shield.model.scale.min_element() <= 0.01 {
                    continue;
                }
                let Some(parent) = shield.parent else {
                    continue;
                };
                let Some((_, mesh)) = shield.mesh(w, live, geometry) else {
                    continue;
                };
                let Some(facing) =
                    clipping::Facing::new(shield.model, shield.mount.q, parent.rotation)
                else {
                    continue;
                };
                let state = self.owners.entry(shield.lifetime()).or_default();
                let local_axis = facing.socket;
                let axis = facing.world;
                let inv = shield.model.q.conjugate();
                let local = facing.model;
                if state.cover.as_ref().is_none_or(|c| {
                    !Arc::ptr_eq(&mesh, &c.mesh) || (c.orientation * local).z < 0.995
                }) {
                    state.cover = Cover::build(mesh, local);
                    state.distance = 0.;
                }
                // A draw-only recovery can publish a new mesh after the fit
                // window closed. Use the same validated snapshot for the
                // displacement history and for this frame's intersection.
                self.scratch.extend(
                    parts
                        .iter()
                        .filter(|v| !v.shield && !shield.same_part(v))
                        .filter_map(|v| {
                            let (generation, mesh) = v.mesh(w, live, geometry)?;
                            Some(Neighbour {
                                id: SurfaceId {
                                    attachment: v.lifetime(),
                                    generation,
                                },
                                model: v.model,
                                mesh,
                            })
                        }),
                );
                state.refresh(shield.outfit, self.scratch.iter().map(|v| v.id));
                let Some(cover) = state.cover.as_ref() else {
                    self.scratch.clear();
                    continue;
                };
                state.last = live.frame;
                let mut gap = 0f32;
                for v in self.scratch.drain(..) {
                    let weapon = v.mesh;
                    let translation =
                        inv * (v.model.position - shield.model.position + axis * state.distance);
                    let rotation = inv * v.model.q;
                    for tri in weapon.iter().step_by(weapon.len().div_ceil(1024).max(1)) {
                        for p in [tri[0], tri[1], tri[2], (tri[0] + tri[1] + tri[2]) / 3.] {
                            let position =
                                (translation + rotation * (p * v.model.scale)) / shield.model.scale;
                            gap = gap.max(cover.gap(position) * shield.model.scale.min_element());
                        }
                        if gap >= 0.015 {
                            break;
                        }
                    }
                }
                let limit = (0.05 - shield.mount.position.dot(local_axis).abs()).clamp(0., 0.015);
                state.distance = (state.distance
                    + (gap - state.distance).clamp(-0.065 * dt, 0.4 * dt))
                .clamp(0., limit);
                if state.distance > 0. && shield.scale > 0.01 {
                    shield.displace(w, live, local_axis * (state.distance / shield.scale));
                }
            }
        }
        self.owners.retain(|_, c| c.last == live.frame);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipping_keeps_each_actor_together_with_the_shield_first() {
        let mut rows = [
            (false, 1, 1),
            (true, 9, 0),
            (true, 7, 0),
            (true, 9, 3),
            (true, 9, 2),
            (true, 9, 1),
        ];
        rows.sort_by_key(|&(member, h, i)| priority(member, h, i));
        assert_eq!(
            rows,
            [
                (true, 7, 0),
                (true, 9, 1),
                (true, 9, 2),
                (true, 9, 0),
                (true, 9, 3),
                (false, 1, 1)
            ]
        );
    }

    #[test]
    fn each_actor_needs_a_current_fit_and_an_eligible_body() {
        let mut scene = Scene::default();
        let mut actor = Subject {
            last: 3,
            ..Default::default()
        };
        let outfit = Some((42, 4));
        scene.begin_actor(outfit, Some(&actor), 3);
        let mut sampled = false;
        scene.collect(|o| {
            assert_eq!(Some(o), outfit);
            sampled = true;
            None
        });
        assert!(sampled);
        scene.begin_actor(None, Some(&actor), 3);
        scene.collect(|_| panic!("unfitted"));
        scene.begin_actor(outfit, Some(&actor), 4);
        scene.collect(|_| panic!("stale actor"));
        actor.natural = true;
        scene.begin_actor(outfit, Some(&actor), 3);
        scene.collect(|_| panic!("ineligible form"));
        scene.begin_actor(outfit, None, 3);
        scene.collect(|_| panic!("missing actor"));
    }

    #[test]
    fn shield_motion_belongs_to_its_outfit_and_verified_neighbours() {
        let mut c = Contact::default();
        let initial = (24, 39);
        let id = |attachment, generation| SurfaceId {
            attachment,
            generation,
        };
        let peers = [id(7, 11), id(8, 12)];
        c.refresh(initial, peers.into_iter());
        c.distance = 0.01;
        for _ in 0..360 {
            c.refresh(initial, peers.into_iter());
            assert_eq!(c.distance, 0.01);
        }
        for (outfit, neighbours) in [
            ((25, 39), peers),
            ((25, 40), peers),
            ((25, 40), [id(7, 11), id(9, 12)]),
            // New readback for the same attachment after the fit deadline.
            ((25, 40), [id(7, 11), id(9, 13)]),
        ] {
            c.distance = 0.01;
            c.refresh(outfit, neighbours.into_iter());
            assert_eq!(c.distance, 0.);
        }
        c.distance = 0.01;
        c.refresh((25, 40), std::iter::empty());
        assert_eq!(c.distance, 0.);
    }
    #[test]
    fn projection_respects_holes_and_outer_layer() {
        let c = Cover::build(
            Arc::new(vec![
                [Vec3::ZERO, Vec3::X, Vec3::Y],
                [Vec3::Z, Vec3::X + Vec3::Z, Vec3::Y + Vec3::Z],
            ]),
            Vec3::Z,
        )
        .unwrap();
        assert_eq!(c.gap(Vec3::new(0.8, 0.8, 2.)), 0.);
        assert!(c.gap(Vec3::new(0.2, 0.2, 1.02)) > 0.02);
        assert!(c.gap(Vec3::new(0.2, 0.2, 0.98)) < 0.);
    }
}
