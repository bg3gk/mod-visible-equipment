//! Signed surface fit for a side-mounted hand crossbow. All probes and
//! distances are in the current scene, including the carrier scale.
use crate::{
    Bounds, Pose,
    back::{Carrier, Contact},
    contact::Tree,
};
use glam::{Quat, Vec2, Vec3};
use std::{cell::OnceCell, sync::Arc};

type Mesh = Arc<Vec<[Vec3; 3]>>;

// A shield's boss, handle and empty corners are all in its local box.
// Build the triangle index only when a probe actually enters the box,
// and share it across all the candidate poses of both hands.
#[derive(Default)]
pub struct Obstacle {
    pub centre: Vec3,
    pub rotation: Quat,
    pub half: Vec3,
    origin: Vec3,
    units: f32,
    axis: Vec3,
    mesh: Option<Mesh>,
    tree: OnceCell<Option<Tree>>,
}

impl Obstacle {
    pub fn from_mount(
        parent: Pose,
        mount: Pose,
        source: Pose,
        bounds: Bounds,
        scale: f32,
        carrier: f32,
    ) -> Self {
        let rotation = (parent.rotation * mount.rotation * source.rotation.conjugate()).normalize();
        Self {
            centre: parent.position
                + parent.rotation * (mount.position * carrier)
                + rotation * ((bounds.centre() - source.position) * (scale * carrier)),
            rotation,
            half: bounds.extent() * (0.5 * scale * carrier),
            origin: bounds.centre(),
            units: scale * carrier,
            // The authored shield socket points inward along its Y axis.
            axis: source.rotation * Vec3::NEG_Y,
            ..Default::default()
        }
    }
    pub fn with_mesh(mut self, mesh: Option<Mesh>, shield: bool) -> Self {
        if !shield {
            self.axis = Vec3::AXES[crate::longest(-self.half)];
        }
        self.mesh = mesh;
        self
    }
    // A positive depth without signed exits is a box estimate. It can
    // penalize a pose but cannot authorize a projected replacement.
    fn probe(&self, p: Vec3, available: &impl Fn() -> bool) -> (f32, Option<[f32; 2]>) {
        let offset = self.rotation.conjugate() * (p - self.centre);
        let broad = (self.half - offset.abs()).min_element().max(0.);
        if broad == 0. || !broad.is_finite() {
            return (0., None);
        }
        let Some(tree) = self.tree.get_or_init(|| {
            let mesh = self.mesh.as_ref()?;
            if !(4..=65_536).contains(&mesh.len())
                || !self.axis.is_normalized()
                || !self.units.is_finite()
                || self.units <= 0.
            {
                return None;
            }
            // A zero-area or flat streaming placeholder must not turn its
            // entire box into empty space. Stop as soon as two separated
            // faces are available along the projection axis.
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for (i, &[a, b, c]) in mesh.iter().enumerate() {
                if i % 512 == 0 && !available() {
                    return None;
                }
                if (b - a).cross(c - a).dot(self.axis).abs() <= 1e-10 {
                    continue;
                }
                let depth = ((a + b + c) / 3.).dot(self.axis);
                lo = lo.min(depth);
                hi = hi.max(depth);
                if hi - lo > 1e-5 {
                    return Tree::build(mesh.clone(), available);
                }
            }
            None
        }) else {
            return (broad, None);
        };
        let from = self.origin + offset / self.units;
        let span = self.half.dot(self.axis.abs()) * 2. / self.units + 0.001;
        // Each query returns the farthest signed hit. Two misses mean
        // an empty part of the silhouette. A single hit on a verified mesh
        // can be a thin edge. Its thickness is zero, not the full box.
        penetration(broad, self.units, |sign| {
            tree.surface(from, self.axis * sign, -span, span)
        })
    }

    #[cfg(test)]
    fn overlap(&self, p: Vec3, available: &impl Fn() -> bool) -> f32 {
        self.probe(p, available).0
    }
}

fn penetration(
    broad: f32,
    units: f32,
    mut surface: impl FnMut(f32) -> Option<f32>,
) -> (f32, Option<[f32; 2]>) {
    match (surface(1.), surface(-1.)) {
        (None, None) => (0., None),
        (Some(a), Some(b)) => {
            let front = a * units;
            let rear = b * units;
            if !front.is_finite() || !rear.is_finite() {
                (broad, None)
            } else if front > 0. && rear > 0. {
                (front.min(rear).min(broad), Some([front, -rear]))
            } else {
                (0., None)
            }
        }
        _ => (broad, None),
    }
}

#[derive(Clone, Copy, Default)]
struct Exit {
    distance: f32,
    lever: Vec3,
}

// All penetrating probes on one obstacle have a forbidden interval
// containing zero. Their union is bounded by two potentially different
// points. Include shallow hits too: sliding can drive them further inside.
#[derive(Clone, Copy, Default)]
struct Span([Exit; 2]);

impl Span {
    fn include(&mut self, distances: [f32; 2], lever: Vec3) {
        for (exit, distance) in self.0.iter_mut().zip(distances) {
            if distance.abs() > exit.distance.abs() {
                *exit = Exit { distance, lever };
            }
        }
    }

    fn ordered(mut self) -> [Exit; 2] {
        if self.0[0].distance.abs() > self.0[1].distance.abs() {
            self.0.swap(0, 1);
        }
        self.0
    }
}

// Linearize each limiting probe around the fitted grip. The innermost
// garment support sets the translation along the body normal. Subtract its
// rotational response so the proposal does not rely on losing that contact.
struct Conflict {
    obstacle: usize,
    exits: [Exit; 2],
    support: Vec3,
    angles: [f32; 5],
}
impl Conflict {
    fn alternatives(
        &self,
        axis: Vec3,
        normal: Vec3,
        along: Vec3,
        up: Vec3,
        scale: f32,
    ) -> [Option<[f32; 5]>; 4] {
        let roll = Quat::from_axis_angle(normal, self.angles[2]);
        let tilt = Quat::from_axis_angle(along, self.angles[3]);
        let mut proposals = [None; 4];
        let (pairs, _) = proposals.as_chunks_mut::<2>();
        for ([slide, turn], exit) in pairs.iter_mut().zip(self.exits) {
            let torque =
                (exit.lever.cross(axis) - self.support.cross(normal) * axis.dot(normal)) / scale;
            let gradient = [
                axis.dot(along),
                axis.dot(up),
                torque.dot(normal),
                torque.dot(roll * along),
                torque.dot(roll * tilt * up),
            ];
            let distance = exit.distance / scale;
            // Prefer a slide that leaves the grip orientation unchanged.
            *slide = project(self.angles, gradient, distance, 2);
            *turn = project(self.angles, gradient, distance, 5);
        }
        proposals
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HipFrame {
    pub normal: Vec3,
    pub along: Vec3,
    pub up: Vec3,
    pub scale: f32,
}

impl HipFrame {
    fn turn(self, angles: [f32; 5]) -> Quat {
        Quat::from_axis_angle(self.normal, angles[2])
            * Quat::from_axis_angle(self.along, angles[3])
            * Quat::from_axis_angle(self.up, angles[4])
    }
}

// Only the winning ordinary pose contributes to these predictions. Each
// garment hit is modeled by a plane perpendicular to the original ray.
// The final fit always measures the real surfaces again.
#[derive(Default)]
struct Contacts {
    clothing: Vec<(Vec3, f32)>,
    blocked: Vec<(Vec3, [f32; 2])>,
}

impl Contacts {
    fn refine(
        &self,
        conflict: &Conflict,
        hip: HipFrame,
        axis: Vec3,
        min_cos: f32,
        trials: &mut [Option<[f32; 5]>; 4],
        available: &impl Fn() -> bool,
    ) -> [bool; 4] {
        let original = conflict.angles;
        let roll = Quat::from_axis_angle(hip.normal, original[2]);
        let tilt = Quat::from_axis_angle(hip.along, original[3]);
        let undo = hip.turn(original).conjugate();
        let (limit, second) = two_largest(self.clothing.iter().map(|&(_, d)| d));
        let supported = limit - second <= SUPPORT_BAND * hip.scale;
        let direction = [axis.dot(hip.along), axis.dot(hip.up), 0., 0., 0.];
        let slide =
            |v: [f32; 5]| direction[0] * (v[0] - original[0]) + direction[1] * (v[1] - original[1]);
        let mut scores = [f32::INFINITY; 2];
        let mut candidates = [None; 2];
        // Each other clothing probe defines one possible pair of supports.
        // Rotation about the body normal leaves their separation unchanged.
        for &(arm, d) in &self.clothing {
            if !available() {
                return [false; 4];
            }
            if d == limit {
                continue;
            }
            let torque = (conflict.support - arm).cross(hip.normal);
            let gradient = [
                0.,
                0.,
                0.,
                torque.dot(roll * hip.along),
                torque.dot(roll * tilt * hip.up),
            ];
            let Some(rotated) = project(original, gradient, limit - d, 5) else {
                continue;
            };
            let turn = hip.turn(rotated);
            if turn.w.abs() < min_cos {
                continue;
            }
            let delta = turn * undo;
            let movement = |p: Vec3| delta * p - p;
            let (first, second) = two_largest(
                self.clothing
                    .iter()
                    .map(|&(p, distance)| distance - hip.normal.dot(movement(p))),
            );
            if first - second > SUPPORT_BAND * hip.scale {
                continue;
            }
            // The limiting stock point can change after this turn. Rebuild
            // both ends using every penetrating point and the new cloth stop.
            let lift = axis.dot(hip.normal) * (first - limit);
            let mut bounds = [0f32; 2];
            for &(p, [front, back]) in &self.blocked {
                let change = axis.dot(movement(p)) + lift;
                bounds[0] = bounds[0].max(front - change);
                bounds[1] = bounds[1].min(back - change);
            }
            for (side, exit) in conflict.exits.iter().enumerate() {
                let goal = bounds[usize::from(exit.distance < 0.)] / hip.scale;
                let pose = project(rotated, direction, goal, 2).unwrap_or(rotated);
                // Saturation can leave a residual even when a step exists.
                if (goal - slide(pose)).abs() > MAX_OVERLAP {
                    continue;
                }
                let cost = (0..5)
                    .map(|i| ((pose[i] - original[i]) / (HIGH[i] - LOW[i])).powi(2))
                    .sum::<f32>();
                if cost < scores[side] {
                    scores[side] = cost;
                    candidates[side] = Some(pose);
                }
            }
        }
        let mut joint = [false; 4];
        for (side, candidate) in candidates.into_iter().enumerate() {
            let Some(pose) = candidate else { continue };
            let index = side * 2;
            let reachable = trials[index].is_some_and(|v| {
                (conflict.exits[side].distance / hip.scale - slide(v)).abs() <= MAX_OVERLAP
            });
            // Keep an attainable, supported slide first. Otherwise use its
            // slot, retaining the direct angular projection as the other try.
            let slot = index + usize::from(supported && reachable);
            if !trials.contains(&Some(pose)) {
                trials[slot] = Some(pose);
                joint[slot] = true;
            }
        }
        joint
    }
}

const LOW: [f32; 5] = [-0.048, -0.036, -0.19, -0.18, -0.16];
const HIGH: [f32; 5] = [0.048, 0.030, 0.19, 0.18, 0.16];
const SUPPORT_BAND: f32 = 0.015;
const MAX_OVERLAP: f32 = 0.006;

// The first attempt can change both the shield section and the garment
// supporting the grip. Use its measured hits to plan the second attempt.
// The arms start at the measured grip, in scene metres.
struct Section<'a> {
    hip: HipFrame,
    angles: [f32; 5],
    obstacle: usize,
    toward: Vec3,
    rear: bool,
    clothing: &'a [(Vec3, f32)],
    hits: &'a [(usize, Vec3, [f32; 2])],
}

impl Section<'_> {
    // Turn the grip about one of its two transverse axes. The change in
    // normal separation over angle t is at least g*t - radius*t²/2,
    // since the rotating lever's acceleration cannot exceed its radius.
    // Take the smallest step that covers the measured support deficit.
    fn support_step(&self, arm: Vec3, deficit: f32) -> Option<[f32; 5]> {
        let h = self.hip;
        let roll = Quat::from_axis_angle(h.normal, self.angles[2]);
        let tilt = Quat::from_axis_angle(h.along, self.angles[3]);
        let axes = [(3, roll * h.along), (4, roll * tilt * h.up)];
        let (axis, step) = axes
            .into_iter()
            .filter_map(|(i, axis)| {
                let velocity = axis.cross(arm);
                let slope = velocity.dot(h.normal);
                let discriminant = slope * slope - 2. * velocity.length() * deficit;
                if discriminant < 0. || slope == 0. {
                    return None;
                }
                let step = (2. * deficit / (slope.abs() + discriminant.sqrt())).copysign(slope);
                (LOW[i]..=HIGH[i])
                    .contains(&(self.angles[i] + step))
                    .then_some((i, step))
            })
            .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))?;
        let mut pose = self.angles;
        pose[axis] += step;
        Some(pose)
    }

    // Recompute both limiting points after the exact rotation. A new
    // garment stop lifts the entire stock, including the obstacle probes.
    fn residual(&self, pose: [f32; 5], limit: f32, min_cos: f32) -> Option<Exit> {
        let h = self.hip;
        let turn = h.turn(pose);
        if turn.w.abs() < min_cos {
            return None;
        }
        let delta = if pose[2..] == self.angles[2..] {
            Quat::IDENTITY
        } else {
            turn * h.turn(self.angles).conjugate()
        };
        let (first, second) = two_largest(
            self.clothing
                .iter()
                .map(|&(arm, d)| d - h.normal.dot(delta * arm - arm)),
        );
        if first - second > SUPPORT_BAND * h.scale {
            return None;
        }
        let slide = h.along * (pose[0] - self.angles[0]) + h.up * (pose[1] - self.angles[1]);
        let shift = slide * h.scale + h.normal * (first - limit);
        self.hits
            .iter()
            .filter(|hit| hit.0 == self.obstacle)
            .map(|&(_, arm, [front, back])| {
                let lever = delta * arm;
                let end = if self.rear { -back } else { front };
                Exit {
                    distance: end - self.toward.dot(lever - arm + shift),
                    lever,
                }
            })
            .max_by(|a, b| a.distance.total_cmp(&b.distance))
    }

    fn correct(&self, next: [f32; 5], min_cos: f32) -> Option<[f32; 5]> {
        let h = self.hip;
        let mut stops = [(Vec3::ZERO, f32::NEG_INFINITY); 2];
        for &hit in self.clothing {
            if hit.1 > stops[0].1 {
                stops = [hit, stops[0]];
            } else if hit.1 > stops[1].1 {
                stops[1] = hit;
            }
        }
        let [(support, limit), (arm, second)] = stops;
        let deficit = limit - second - SUPPORT_BAND * h.scale;
        let tolerance = MAX_OVERLAP * h.scale;
        let mut gradient = [self.toward.dot(h.along), self.toward.dot(h.up), 0., 0., 0.];
        // Preserve an attainable planned turn if both contacts remain.
        let pose = if deficit > 0. {
            self.support_step(support - arm, deficit)?
        } else {
            if let Some(exit) = self.residual(next, limit, min_cos) {
                if exit.distance <= tolerance {
                    return None;
                }
                let direction = Vec2::new(gradient[0], gradient[1]);
                let low = Vec2::new(LOW[0], LOW[1]);
                let high = Vec2::new(HIGH[0], HIGH[1]);
                let weighted = direction * (high - low) * (high - low);
                let norm = direction.dot(weighted);
                if norm > 0. {
                    let step = weighted * (exit.distance / h.scale / norm);
                    let planned = Vec2::new(next[0], next[1]);
                    let target = (planned + step).clamp(low, high);
                    if step.is_finite()
                        && exit.distance - direction.dot(target - planned) * h.scale <= tolerance
                    {
                        let mut slide = next;
                        slide[0] = target.x;
                        slide[1] = target.y;
                        return Some(slide);
                    }
                }
            }
            self.angles
        };
        // Roll about the garment normal changes the distance to the rim
        // while preserving the predicted support separation. Include its
        // leverage when the grip cannot slide far enough on its own.
        let exit = self.residual(pose, limit, min_cos)?;
        if exit.distance <= tolerance {
            return Some(pose);
        }
        gradient[2] = exit.lever.cross(self.toward).dot(h.normal) / h.scale;
        let joint = project(pose, gradient, exit.distance / h.scale, 3)?;
        (self.residual(joint, limit, min_cos)?.distance <= tolerance).then_some(joint)
    }
}

// Least displacement in the existing search ranges. Clamp saturated
// coordinates first, then project the residual onto the remaining axes.
fn project(
    origin: [f32; 5],
    gradient: [f32; 5],
    mut distance: f32,
    axes: usize,
) -> Option<[f32; 5]> {
    let mut active = [true; 5];
    let mut next = origin;
    let weight = |i: usize| (HIGH[i] - LOW[i]).powi(2);
    for _ in 0..axes {
        let norm = (0..axes)
            .filter(|&i| active[i])
            .map(|i| gradient[i].powi(2) * weight(i))
            .sum::<f32>();
        if norm <= 0. || !norm.is_finite() {
            break;
        }
        let step = |i: usize| origin[i] + distance * gradient[i] * weight(i) / norm;
        if let Some(i) = (0..axes).find(|&i| active[i] && !(LOW[i]..=HIGH[i]).contains(&step(i))) {
            next[i] = step(i).clamp(LOW[i], HIGH[i]);
            distance -= (next[i] - origin[i]) * gradient[i];
            active[i] = false;
        } else {
            for i in 0..axes {
                if active[i] {
                    next[i] = step(i);
                }
            }
            break;
        }
    }
    (next != origin && next.iter().all(|v| v.is_finite())).then_some(next)
}
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub pose: Pose,
    pub gap: f32,
    pub supports: usize,
    pub overlap: f32,
}

/// Scene distances measured on the original probes, before the final
/// orientation check. The second delta excludes the common clothing gap.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub obstacle: Option<usize>,
    pub overlap: f32,
    pub supports: usize,
    pub second_delta: f32,
}

fn two_largest(values: impl Iterator<Item = f32>) -> (f32, f32) {
    values.fold((f32::NEG_INFINITY, f32::NEG_INFINITY), |(a, b), d| {
        if d > a { (d, a) } else { (a, b.max(d)) }
    })
}

impl Sample {
    fn from_hits(
        obstacle: Option<usize>,
        overlap: f32,
        supports: usize,
        distances: impl Iterator<Item = f32>,
    ) -> Self {
        let (first, second) = two_largest(distances);
        Self {
            obstacle,
            overlap,
            supports,
            second_delta: first - second,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Projection {
    #[default]
    NotTried,
    NoStep,
    Duplicate,
    Angle,
    Garment,
    Crowded(Sample),
    Support(Sample),
    Recheck(Sample),
    Accepted(Sample),
}

/// The deepest probe of a trial on the original limiting obstacle.
/// All distances are in scene metres. Exits are signed along the same
/// obstacle axis in both poses. An absent prior interval means this
/// probe did not penetrate that obstacle at the ordinary pose.
#[derive(Clone, Copy, Debug)]
pub struct Witness {
    pub probe: usize,
    pub before: Option<[f32; 2]>,
    pub after: [f32; 2],
    pub axial: f32,
    pub transverse: f32,
    pub predicted_axial: f32,
    pub lift: f32,
    pub predicted_lift: f32,
}

/// Inputs to the local prediction, not the source meshes. The levers
/// start at the grip of the ordinary pose. Their order preserves ties.
#[derive(Debug)]
pub struct Prediction {
    pub probe: usize,
    pub hip: HipFrame,
    pub axis: Vec3,
    pub min_cos: f32,
    pub angles: [f32; 5],
    pub support: Vec3,
    pub clothing: Vec<(Vec3, f32)>,
    pub blocked: Vec<(usize, Vec3, [f32; 2])>,
    pub witnesses: [Option<Witness>; 4],
}

impl Prediction {
    fn measure(
        &self,
        probe: usize,
        point: Vec3,
        after: [f32; 2],
        trial: [f32; 5],
        joint: bool,
        limit: f32,
    ) -> Witness {
        let h = self.hip;
        let initial = self.angles;
        let start = h.turn(initial);
        let end = h.turn(trial);
        let arm = start * point;
        let shift = |v: [f32; 5]| (h.along * v[0] + h.up * v[1]) * h.scale;
        let slide = shift(trial) - shift(initial);
        let first = self
            .clothing
            .iter()
            .map(|&(_, d)| d)
            .fold(f32::NEG_INFINITY, f32::max);
        let lift = limit - first;
        let change = slide + (end * point - arm) + h.normal * lift;
        let axial = self.axis.dot(change);
        // The joint prediction uses the exact turn and frozen garment
        // planes. The direct projection linearizes around the first stop.
        let (movement, predicted_lift) = if joint {
            let turn = end * start.conjugate();
            let moved = |p: Vec3| turn * p - p;
            let next = self
                .clothing
                .iter()
                .map(|&(p, d)| d - h.normal.dot(moved(p)))
                .fold(f32::NEG_INFINITY, f32::max);
            (moved(arm), next - first)
        } else {
            let roll = Quat::from_axis_angle(h.normal, initial[2]);
            let tilt = Quat::from_axis_angle(h.along, initial[3]);
            let omega = h.normal * (trial[2] - initial[2])
                + (roll * h.along) * (trial[3] - initial[3])
                + (roll * tilt * h.up) * (trial[4] - initial[4]);
            (omega.cross(arm), -h.normal.dot(omega.cross(self.support)))
        };
        Witness {
            probe,
            before: self
                .blocked
                .iter()
                .find(|hit| hit.0 == probe)
                .map(|hit| hit.2),
            after,
            axial,
            transverse: (change - self.axis * axial).length(),
            predicted_axial: self.axis.dot(slide + movement + h.normal * predicted_lift),
            lift,
            predicted_lift,
        }
    }
}

/// Diagnostics for a completed replay only. Indices start at zero.
/// Two attempts per exit, nearer first.
#[derive(Debug, Default)]
pub struct Search {
    pub maxima: Vec<f32>,
    pub ordinary_index: usize,
    pub ordinary: Sample,
    /// Signed boundaries of the combined blocked interval, nearer first.
    pub exits: Option<[f32; 2]>,
    /// True for a coupled support and obstacle projection.
    pub joint: [bool; 4],
    pub projections: [Projection; 4],
    pub prediction: Option<Box<Prediction>>,
}

impl Contact<'_> {
    // The inner contacts that determine cloth clearance miss the outer
    // stock and limbs. Sample both faces in the direction of the back
    // independently of the direction toward the hip.
    fn neighbour_points(&self, q: Quat, available: &impl Fn() -> bool) -> Option<Vec<Vec3>> {
        let normal = (q.conjugate() * self.normal).try_normalize()?;
        let mut points = Vec::new();
        for axis in [normal, -normal] {
            let side = crate::support_points(
                self.mesh?,
                self.bounds.extent(),
                self.bounds.centre(),
                axis,
                available,
            )?;
            points.extend(side);
        }
        Some(points)
    }
    /// Recheck a previously confirmed pose against the current neighbours
    /// before falling back to it during a conflict.
    pub fn clears(
        &self,
        parent: Pose,
        pose: Pose,
        scale: f32,
        neighbours: &[Obstacle],
        available: impl Fn() -> bool,
    ) -> bool {
        self.check_clearance(parent, pose, scale, neighbours, false, available)
    }
    fn check_clearance(
        &self,
        parent: Pose,
        pose: Pose,
        scale: f32,
        neighbours: &[Obstacle],
        projected: bool,
        available: impl Fn() -> bool,
    ) -> bool {
        let base = parent.position + parent.rotation * (pose.position * scale);
        let q = parent.rotation * pose.rotation * self.source.rotation.conjugate();
        self.neighbour_points(q, &available).is_some_and(|points| {
            points.iter().all(|&p| {
                let world = base + q * ((p - self.source.position) * (self.scale * scale));
                neighbours.iter().all(|n| {
                    let (depth, exits) = n.probe(world, &available);
                    depth <= MAX_OVERLAP * scale && (!projected || depth == 0. || exits.is_some())
                })
            }) && available()
        })
    }
    pub fn hip(
        &self,
        carrier: &Carrier,
        parent: Pose,
        original: Pose,
        left: bool,
        neighbours: &[Obstacle],
        available: impl Fn() -> bool,
    ) -> Option<Fit> {
        self.solve::<false>(carrier, parent, original, left, neighbours, available)
            .map(|(fit, _)| fit)
    }
    /// Return the individual maxima from the winning candidate's original
    /// probes. Reprojecting a pose after a round trip through a bone can
    /// change the hit on the edge of a triangle.
    pub fn hip_with_overlaps(
        &self,
        carrier: &Carrier,
        parent: Pose,
        original: Pose,
        left: bool,
        neighbours: &[Obstacle],
        available: impl Fn() -> bool,
    ) -> Option<(Fit, Box<Search>)> {
        let (fit, search) =
            self.solve::<true>(carrier, parent, original, left, neighbours, &available)?;
        // A box-only estimate cannot isolate the effect of the shield rim.
        (available()
            && !neighbours
                .iter()
                .any(|n| n.tree.get().is_some_and(Option::is_none)))
        .then_some((fit, search?))
    }
    fn solve<const MEASURE: bool>(
        &self,
        carrier: &Carrier,
        parent: Pose,
        original: Pose,
        left: bool,
        neighbours: &[Obstacle],
        available: impl Fn() -> bool,
    ) -> Option<(Fit, Option<Box<Search>>)> {
        let query = carrier.surface?;
        let side = |s: &str| {
            (carrier.joint)(&format!("Dummy_Sheath_Hip_{s}"))
                .or_else(|| (carrier.joint)(&format!("Hip_{s}")))
                .or_else(|| (carrier.joint)(&format!("Thigh_{s}")))
                .map(|p| p.1.position)
        };
        let l = side("L")?;
        let r = side("R")?;
        let lateral = (l - r).try_normalize()? * if left { 1. } else { -1. };
        let mid = (l + r) * 0.5;
        let spine = (carrier.joint)("Spine2_M")
            .or_else(|| (carrier.joint)("Spine1_M"))?
            .1
            .position;
        let tangent = lateral.cross(spine - mid).try_normalize()?;
        let up = tangent.cross(lateral);
        let scale = carrier.scale;
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let base = parent.position + parent.rotation * (original.position * scale);
        let q = parent.rotation * original.rotation * self.source.rotation.conjugate();
        // Sockets can be shifted behind the hip, especially with a shield.
        // A purely lateral ray from the grip then misses the torso entirely.
        // Measure around the grip, not the centre of the bow limbs.
        let grip = base - mid;
        let depth = grip.dot(tangent).clamp(-0.23 * scale, 0.23 * scale);
        let normal =
            (lateral * grip.dot(lateral).max(0.08 * scale) + tangent * depth).try_normalize()?;
        let along = normal.cross(up);
        let hip = HipFrame {
            normal,
            along,
            up,
            scale,
        };
        let samples = crate::support_points(
            self.mesh?,
            self.bounds.extent(),
            self.bounds.centre(),
            q.conjugate() * normal,
            &available,
        )?;
        let offset = |p| q * ((p - self.source.position) * (self.scale * scale));
        let offsets: Vec<_> = samples.into_iter().map(offset).collect();
        let mut outer = Vec::new();
        let mut both_faces = true;
        if !neighbours.is_empty() {
            if let Some(points) = self.neighbour_points(q, &available) {
                outer.extend(points.into_iter().map(offset));
            } else {
                // Clothing probes alone cannot establish stock clearance.
                both_faces = false;
                outer.extend_from_slice(&offsets);
            }
        }
        let mut best = None;
        let mut selected = MEASURE.then(Box::<Search>::default);
        let mut maxima = if MEASURE {
            vec![0f32; neighbours.len()]
        } else {
            Vec::new()
        };
        let mut cost = f32::INFINITY;
        let local = parent.rotation.conjugate();
        // Leave the authored grip orientation alone when the initial pose
        // already has several contacts and adequate room for adjacent items.
        let standard = [
            (0., 0., 0., 0., 0.),
            (0., 0., 0., 0.10, 0.),
            (0., 0., 0., -0.10, 0.),
            (0., 0., 0., 0., 0.12),
            (0., 0., 0., 0., -0.12),
            (0.016, 0., 0.14, 0., 0.),
            (-0.016, 0., -0.14, 0., 0.),
            (0., 0.018, 0., 0.16, 0.),
            (0., -0.018, 0., -0.16, 0.),
            (0.022, 0.012, -0.1, 0., 0.16),
            (-0.022, -0.012, 0.1, 0., -0.16),
        ];
        // A wide shield rim or a second bow can cover the entire nominal
        // range. Try moving the full width of a grip only in that case.
        let extended = [
            (0., 0.03, 0., 0., 0.),
            (0., -0.03, 0., 0., 0.),
            (0.035, 0., 0.12, 0., -0.10),
            (-0.035, 0., -0.12, 0., 0.10),
            (0.042, -0.024, 0.19, 0.18, -0.14),
            (-0.042, -0.024, -0.19, 0.18, 0.14),
            (0.048, -0.036, 0.12, -0.18, 0.14),
            (-0.048, -0.036, -0.12, -0.18, -0.14),
        ];
        let mut fixed = standard.into_iter().chain(extended);
        let count = standard.len() + extended.len();
        let mut conflict: Option<Conflict> = None;
        let mut contacts = Contacts::default();
        let mut clothing = Vec::with_capacity(offsets.len());
        let mut intersections = Vec::new();
        // Only the measured solve needs stable indices. Keep them out of
        // the ordinary solver's intersection buffer.
        let mut probe_ids = Vec::new();
        let mut blocked_ids = Vec::new();
        let mut ordinary_probe = None;
        let mut extra = [None; 4];
        let mut min_cos = 1f32;
        for i in 0..count + extra.len() {
            if i == standard.len() && best.is_none_or(|fit: Fit| fit.overlap <= MAX_OVERLAP * scale)
            {
                break;
            }
            let refining = i >= count;
            let (slide, lift, roll, tilt, yaw) = if let Some(next) = fixed.next() {
                next
            } else {
                if i == count {
                    if best.is_none_or(|fit| fit.overlap <= MAX_OVERLAP * scale) || !available() {
                        break;
                    }
                    let Some(c) = &conflict else {
                        break;
                    };
                    let obstacle = &neighbours[c.obstacle];
                    if let Some(search) = &mut selected {
                        search.exits = Some(c.exits.map(|exit| exit.distance));
                    }
                    let axis = obstacle.rotation * obstacle.axis;
                    extra = c.alternatives(axis, normal, along, up, scale);
                    let joint = contacts.refine(c, hip, axis, min_cos, &mut extra, &available);
                    if let Some(search) = &mut selected {
                        search.joint = joint;
                        if MEASURE && let Some(probe) = ordinary_probe {
                            search.prediction = Some(Box::new(Prediction {
                                probe,
                                hip,
                                axis,
                                min_cos,
                                angles: c.angles,
                                support: c.support,
                                clothing: contacts.clothing.clone(),
                                blocked: contacts
                                    .blocked
                                    .iter()
                                    .zip(&blocked_ids)
                                    .map(|(&(arm, ends), &id)| (id, arm, ends))
                                    .collect(),
                                witnesses: [None; 4],
                            }));
                        }
                    }
                }
                let n = i - count;
                let Some([s, l, r, t, y]) = extra[n] else {
                    if let Some(search) = &mut selected {
                        search.projections[n] = Projection::NoStep;
                    }
                    continue;
                };
                if extra[..n].contains(&extra[n]) {
                    if let Some(search) = &mut selected {
                        search.projections[n] = Projection::Duplicate;
                    }
                    continue;
                }
                (s, l, r, t, y)
            };
            let angles = [slide, lift, roll, tilt, yaw];
            let turn = hip.turn(angles);
            if refining && turn.w.abs() < min_cos {
                if let Some(search) = &mut selected {
                    search.projections[i - count] = Projection::Angle;
                }
                continue;
            }
            min_cos = min_cos.min(turn.w.abs());
            let first_attempt = refining && (i - count).is_multiple_of(2);
            let shift = (along * slide + up * lift) * scale;
            let mut support = Vec3::ZERO;
            let mut limit = f32::NEG_INFINITY;
            clothing.clear();
            for &point in &offsets {
                if !available() {
                    return best.map(|fit| (fit, selected));
                }
                let arm = turn * point;
                let p = base + shift + arm;
                // Never project across the central plane to the opposite hip.
                let start = (-0.225 * scale).max(0.045 * scale - (p - mid).dot(normal));
                if start < 0.105 * scale
                    && let Some(d) =
                        query(p, normal, start, 0.105 * scale).filter(|x| x.is_finite())
                {
                    let hit = p + normal * d - mid;
                    if hit.dot(lateral) >= -0.015 * scale
                        && hit.reject_from_normalized(up).length() < 0.34 * scale
                    {
                        if d > limit {
                            limit = d;
                            support = arm;
                        }
                        clothing.push((arm, d));
                    }
                }
            }
            if clothing.len() < 2 {
                if refining && let Some(search) = &mut selected {
                    search.projections[i - count] = Projection::Garment;
                }
                continue;
            }
            let displacement = limit + 0.0025 * scale;
            let distances = || clothing.iter().map(|&(_, d)| d);
            let supports = distances()
                .filter(|&d| limit - d <= SUPPORT_BAND * scale)
                .count();
            let gap = distances()
                .map(|d| (limit - d).min(0.055 * scale))
                .sum::<f32>()
                / clothing.len() as f32;
            let delta = normal * displacement;
            let mut overlap = 0f32;
            let mut deepest = None;
            let mut peak = None;
            let mut complete = both_faces;
            intersections.clear();
            if MEASURE {
                probe_ids.clear();
                maxima.fill(0.);
            }
            for (probe, &p) in outer.iter().enumerate() {
                if !available() {
                    return best.map(|fit| (fit, selected));
                }
                let lever = turn * p;
                let world = base + shift + lever + delta;
                for (index, n) in neighbours.iter().enumerate() {
                    let (depth, exits) = n.probe(world, &available);
                    if depth > 0. {
                        if let Some(distances) = exits {
                            if !refining || first_attempt {
                                intersections.push((index, lever, distances));
                                if MEASURE && !refining {
                                    probe_ids.push(probe);
                                }
                            }
                        } else {
                            complete = false;
                        }
                    }
                    if depth > overlap {
                        overlap = depth;
                        deepest = Some(index);
                        if MEASURE {
                            peak = exits.map(|ends| (probe, ends));
                        }
                    }
                    if MEASURE {
                        maxima[index] = maxima[index].max(depth);
                    }
                }
            }
            if !available() {
                return best.map(|fit| (fit, selected));
            }
            // Keep box penalties in the ordinary solver. Do not derive a
            // projection from partial data or report it as measured.
            if !complete {
                if MEASURE {
                    return None;
                }
                if refining {
                    continue;
                }
            }
            let score = overlap * 6.
                + gap
                + 0.18 * shift.length()
                + scale * (0.016 * (roll.abs() + tilt.abs() + yaw.abs()) + 0.012 / supports as f32)
                + 0.03 * displacement.abs();
            // A confirmed pose wins over a conflicting one even if the
            // latter has more clothing contacts.
            let crowded = overlap > MAX_OVERLAP * scale;
            if crowded
                && first_attempt
                && let Some(c) = &conflict
                && deepest == Some(c.obstacle)
                && let Some(next) = extra[i - count + 1]
                && !extra[..=i - count].contains(&Some(next))
                && !extra[i - count + 2..].contains(&Some(next))
            {
                let obstacle = &neighbours[c.obstacle];
                let exit = c.exits[(i - count) / 2].distance;
                let section = Section {
                    hip,
                    angles,
                    obstacle: c.obstacle,
                    toward: (obstacle.rotation * obstacle.axis) * exit.signum(),
                    rear: exit < 0.,
                    clothing: &clothing,
                    hits: &intersections,
                };
                if let Some(revised) = section.correct(next, min_cos)
                    && !extra.contains(&Some(revised))
                {
                    extra[i - count + 1] = Some(revised);
                    if let Some(search) = &mut selected {
                        search.joint[i - count + 1] = true;
                    }
                }
            }
            let was_crowded = best.is_some_and(|fit| fit.overlap > MAX_OVERLAP * scale);
            if refining && let Some(search) = &mut selected {
                let sample = Sample::from_hits(deepest, overlap, supports, distances());
                if MEASURE
                    && deepest == search.ordinary.obstacle
                    && let Some((probe, ends)) = peak
                    && let Some(input) = &mut search.prediction
                {
                    input.witnesses[i - count] = Some(input.measure(
                        probe,
                        outer[probe],
                        ends,
                        angles,
                        search.joint[i - count],
                        limit,
                    ));
                }
                search.projections[i - count] = if crowded {
                    Projection::Crowded(sample)
                } else if supports < 2 {
                    Projection::Support(sample)
                } else {
                    Projection::Recheck(sample)
                };
            }
            if best.is_none() || (crowded, score) < (was_crowded, cost) {
                let pose = Pose {
                    position: original.position + local * (shift + delta) / scale,
                    rotation: (local * turn * parent.rotation * original.rotation).normalize(),
                };
                // A projection is only a proposal. Require measured contact,
                // then resample both faces at the final orientation before
                // replacing a complete fit. Keep the old winner on timeout.
                if refining
                    && (crowded
                        || supports < 2
                        || !self.check_clearance(parent, pose, scale, neighbours, true, &available)
                        || !available())
                {
                    continue;
                }
                cost = score;
                if let Some(search) = &mut selected {
                    search.maxima.clone_from(&maxima);
                    if refining {
                        if let Projection::Recheck(sample) = search.projections[i - count] {
                            search.projections[i - count] = Projection::Accepted(sample);
                        }
                    } else {
                        search.ordinary_index = i;
                        if MEASURE {
                            ordinary_probe = peak.map(|(probe, _)| probe);
                        }
                        search.ordinary =
                            Sample::from_hits(deepest, overlap, supports, distances());
                    }
                }
                if crowded {
                    conflict = deepest.filter(|_| complete).map(|obstacle| {
                        let mut span = Span::default();
                        contacts.clothing.clone_from(&clothing);
                        contacts.blocked.clear();
                        if MEASURE {
                            blocked_ids.clear();
                        }
                        for (j, &(index, lever, exits)) in intersections.iter().enumerate() {
                            if index == obstacle {
                                contacts.blocked.push((lever, exits));
                                if MEASURE {
                                    blocked_ids.push(probe_ids[j]);
                                }
                                span.include(exits, lever);
                            }
                        }
                        Conflict {
                            obstacle,
                            exits: span.ordered(),
                            support,
                            angles,
                        }
                    });
                }
                best = Some(Fit {
                    pose,
                    gap: displacement - limit,
                    supports,
                    overlap,
                });
            }
            if cost < 0.005 * scale || (refining && !crowded) {
                break;
            }
        }
        best.map(|fit| (fit, selected))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_intervals_follow_the_planned_turn_and_new_clothing_stop() {
        // Signed stock exits and normal projections from two shield
        // measurements. The levers and garment planes are synthetic.
        for (ends, normal) in [
            ([0.030940807, -0.009068142], 0.639361_f32),
            ([0.015967367, -0.018817722], 0.6664474),
        ] {
            for sign in [-1., 1.] {
                for scale in [0.8, 1., 1.3] {
                    let hip = HipFrame {
                        normal: Vec3::X,
                        along: Vec3::Z,
                        up: Vec3::Y,
                        scale,
                    };
                    let toward = Vec3::new(normal, 0., (1. - normal * normal).sqrt());
                    let trial = [0., 0., 0., 0., 0.10];
                    let turn = hip.turn(trial);
                    let limit = 0.01 * scale;
                    let arm = -Vec3::Z * (0.10 * scale);
                    let other = limit - 0.004 * scale;
                    let clothing = [(Vec3::ZERO, limit), (arm, other)];
                    let lifted = other - (turn * arm - arm).x - limit;
                    assert!(lifted > 0.);
                    let min_cos = turn.w.abs();
                    let mut section = Section {
                        hip,
                        angles: [0.; 5],
                        obstacle: 1,
                        toward,
                        rear: sign < 0.,
                        clothing: &clothing,
                        hits: &[],
                    };
                    assert!(section.correct(trial, min_cos).is_none());
                    let stock = Vec3::X * (0.02 * scale);
                    let outside = if sign < 0. {
                        ends
                    } else {
                        [-ends[1], -ends[0]]
                    };
                    // Neither a shallow intersection nor a different
                    // obstacle can displace the limiting point.
                    let hits = [
                        (1, stock, outside.map(|x| x * scale)),
                        (1, Vec3::ZERO, [0.001 * scale, -0.001 * scale]),
                        (0, stock, [0.09, -0.09]),
                    ];
                    section.hits = &hits;
                    let revised = section.correct(trial, min_cos).unwrap();
                    assert_eq!(&revised[2..], &trial[2..]);
                    let movement = hip.along * (revised[0] * scale)
                        + hip.normal * lifted
                        + (turn * stock - stock);
                    assert!((toward.dot(movement) + ends[1] * scale).abs() < 1e-6);
                    assert!(section.correct(revised, min_cos).is_none());
                    section.angles[0] = HIGH[0];
                    assert!(section.correct(trial, min_cos).is_none());
                }
            }
        }
    }

    #[test]
    fn a_saturated_slide_uses_roll_after_recovering_the_second_support() {
        // The support spread and remaining penetration are measured.
        // These synthetic levers separate tilt from roll.
        for sign in [-1., 1.] {
            for scale in [0.8, 1., 1.3] {
                let hip = HipFrame {
                    normal: Vec3::X,
                    along: Vec3::Z,
                    up: Vec3::Y,
                    scale,
                };
                let min_cos = hip.turn([0., 0., HIGH[2], HIGH[3], LOW[4]]).w.abs();
                let clothing = [
                    (Vec3::ZERO, 0.),
                    (Vec3::Y * (0.10 * scale), -0.016417318 * scale),
                ];
                let stock = Vec3::Y * (0.04 * scale);
                let ends = [0.009379578 * scale, -0.009379578 * scale];
                let hits = [(0, stock, ends), (0, -stock, ends)];
                let mut section = Section {
                    hip,
                    angles: [sign * HIGH[0], 0., 0., 0., 0.],
                    obstacle: 0,
                    toward: Vec3::Z * sign,
                    rear: sign < 0.,
                    clothing: &clothing,
                    hits: &hits[..1],
                };
                let planned = [0.; 5];
                let revised = section.correct(planned, min_cos).unwrap();
                assert_eq!(revised[..2], section.angles[..2]);
                assert!(revised[2] * sign > 0. && revised[3] > 0.);
                assert!((0..5).all(|i| (LOW[i]..=HIGH[i]).contains(&revised[i])));
                let turn = hip.turn(revised);
                assert!(turn.w.abs() >= min_cos);
                let separation = clothing[1].1 - (turn * clothing[1].0).x;
                assert!(separation.abs() <= SUPPORT_BAND * scale);
                let motion = section.toward.dot(turn * stock - stock);
                assert!(ends[0] - motion <= MAX_OVERLAP * scale);
                assert!(section.correct(planned, 1.).is_none());
                // The opposite lever would move deeper into the shield.
                section.hits = &hits;
                assert!(section.correct(planned, min_cos).is_none());
            }
        }
    }

    #[test]
    fn an_axial_envelope_cannot_prove_a_transverse_intersection() {
        // Both obstacles have identical outer faces. One is solid, the
        // other has an open passage between two closed plates.
        let half = Vec3::new(0.03, 0.010870504, 0.03);
        let obstacle = |gap: f32| {
            let mut faces = Vec::new();
            let mut slab = |low: f32, high: f32| {
                let extent = Vec3::new(half.x, (high - low) * 0.5, half.z);
                let centre = Vec3::Y * ((low + high) * 0.5);
                for i in 0..3 {
                    let side = |j: usize| Vec3::AXES[j % 3] * extent[j % 3];
                    let u = side(i + 1);
                    let v = side(i + 2);
                    for sign in [-1., 1.] {
                        let c = centre + side(i) * sign;
                        let u = u * sign;
                        faces.extend([
                            [c - u - v, c + u - v, c + u + v],
                            [c - u - v, c + u + v, c - u + v],
                        ]);
                    }
                }
            };
            if gap == 0. {
                slab(-half.y, half.y);
            } else {
                slab(-half.y, -gap);
                slab(gap, half.y);
            }
            Obstacle::from_mount(
                Pose::default(),
                Pose::default(),
                Pose::default(),
                Bounds {
                    lo: -half,
                    hi: half,
                },
                1.,
                1.,
            )
            .with_mesh(Some(Arc::new(faces)), true)
        };
        let probe = Vec3::X * 0.001;
        let edge = Vec3::new(0.05, 0., 0.01);
        let solid = obstacle(0.);
        let plates = obstacle(0.007);
        let measured = solid.probe(probe, &|| true);
        let separated = plates.probe(probe, &|| true);
        assert!(measured.0 > MAX_OVERLAP && separated.0 > MAX_OVERLAP);
        for (a, b) in measured.1.unwrap().into_iter().zip(separated.1.unwrap()) {
            assert!((a - b).abs() < 1e-6);
        }
        // A segment test queries the actual triangles, independently of
        // the axial silhouette. Only the solid intersects the stock edges.
        let crosses = |item: &Obstacle, a: Vec3, b: Vec3| {
            let tree = item.tree.get().unwrap().as_ref().unwrap();
            tree.surface(a, b - a, 0., 1.).is_some_and(|t| t < 1.)
        };
        for b in [edge, Vec3::new(edge.x, 0., -edge.z)] {
            assert!(crosses(&solid, probe, b));
            assert!(!crosses(&plates, probe, b));
        }
        // Conversely, both endpoints can miss a solid that the edge crosses.
        assert_eq!(solid.overlap(-edge, &|| true), 0.);
        assert_eq!(solid.overlap(edge, &|| true), 0.);
        assert!(crosses(&solid, -edge, edge));
    }

    #[test]
    fn support_and_slide_compete_for_the_same_angular_freedom() {
        let hip = HipFrame {
            normal: Vec3::X,
            along: Vec3::Z,
            up: Vec3::Y,
            scale: 1.,
        };
        let min_cos = hip.turn([0., 0., 0.19, 0.18, -0.14]).w.abs();
        // Only the measured support spread, interval extrema, maximum
        // depth and ordinary angles are inputs from the two shield trials.
        // The stock levers, projection axes and individual hits are synthetic.
        for (spread, angles, axis, intervals) in [
            (
                0.028730291,
                [0., -0.018, 0., -0.16, 0.],
                Vec3::Z,
                [[0.004705, -0.038011868], [0.042_716_49, -0.012124741]],
            ),
            (
                0.010165342,
                [0., 0., 0., 0., -0.12],
                Vec3::new(3f32.sqrt(), 0., 1.) * 0.5,
                [[0.031829865, -0.006], [0.010990573, -0.03227571]],
            ),
        ] {
            let mut contacts = Contacts {
                clothing: vec![(Vec3::ZERO, 0.), (Vec3::new(spread, 0.20, 0.), -spread)],
                blocked: vec![
                    (Vec3::NEG_Y * 0.22, intervals[0]),
                    (Vec3::ZERO, intervals[1]),
                ],
            };
            let mut span = Span::default();
            for &(arm, pair) in &contacts.blocked {
                span.include(pair, arm);
            }
            let c = Conflict {
                obstacle: 0,
                support: Vec3::ZERO,
                exits: span.ordered(),
                angles,
            };
            let initial = c.alternatives(axis, hip.normal, hip.along, hip.up, hip.scale);
            let mut trials = initial;
            assert_eq!(
                contacts.refine(&c, hip, axis, min_cos, &mut trials, &|| false),
                [false; 4]
            );
            assert_eq!(trials, initial);
            let flags = contacts.refine(&c, hip, axis, min_cos, &mut trials, &|| true);
            assert!(flags[0]);
            assert_eq!(trials[1], initial[1]);
            if spread < 0.015 {
                // Two existing supports, but even maximum slide leaves
                // more than 6 mm of penetration on the near side.
                assert!(c.exits[0].distance - initial[0].unwrap()[0] * axis.z > 0.006);
            } else {
                assert!(flags[2]);
            }
            let adjusted = trials[0].unwrap();
            let rotation = hip.turn(adjusted);
            assert!(rotation.w.abs() >= min_cos);
            let change = rotation * hip.turn(angles).conjugate();
            let second = change * contacts.clothing[1].0;
            assert!(second.x.abs() < 0.015);
            let movement = Vec3::Z * adjusted[0]
                + Vec3::Y * (adjusted[1] - angles[1])
                + Vec3::X * (-second.x).max(0.);
            for &(arm, [front, rear]) in &contacts.blocked {
                let shift = axis.dot(change * arm - arm + movement);
                assert!(shift >= front - 0.006 || shift <= rear + 0.006);
            }
            contacts.clothing.reverse();
            contacts.blocked.reverse();
            let mut reversed = initial;
            assert_eq!(
                contacts.refine(&c, hip, axis, min_cos, &mut reversed, &|| true),
                flags
            );
            assert_eq!(reversed, trials);
        }
    }

    #[test]
    fn a_shallow_hit_can_limit_the_common_exit_without_another_ray() {
        // The first interval is a measured shield probe. Two synthetic
        // points make the limiting point different on each side.
        let points = [
            (0.032435, 0.010494, Vec3::ZERO),
            (0.003307, 0.039622, Vec3::Y * 0.10),
            (0.045, 0.009, Vec3::NEG_Y * 0.10),
        ];
        let overlap = |delta: f32| {
            points
                .iter()
                .map(|&(front, rear, _)| (front - delta).min(rear + delta))
                .fold(0., f32::max)
        };
        assert!((overlap(0.) - 0.010494).abs() < 1e-7);
        assert!((overlap(-0.010494) - 0.013801).abs() < 1e-7);
        assert!(overlap(0.032435) > 0.006);
        for order in [[0, 1, 2], [2, 1, 0], [1, 0, 2]] {
            let mut span = Span::default();
            let mut rays = 0;
            for index in order {
                let (front, rear, lever) = points[index];
                let (_, exits) = penetration(0.2, 1., |sign| {
                    rays += 1;
                    Some(if sign > 0. { front } else { rear })
                });
                span.include(exits.unwrap(), lever);
            }
            let conflict = Conflict {
                obstacle: 0,
                exits: span.ordered(),
                support: Vec3::ZERO,
                angles: [0.; 5],
            };
            assert_eq!(conflict.exits.map(|e| e.distance), [-0.039622, 0.045]);
            assert_eq!(conflict.exits.map(|e| e.lever), [points[1].2, points[2].2]);
            let projections = conflict.alternatives(Vec3::Z, Vec3::X, Vec3::Z, Vec3::Y, 1.);
            for i in [0, 2] {
                assert!(overlap(projections[i].unwrap()[0]) < 1e-7);
                assert!(projections[i + 1].unwrap()[2] < 0.);
            }
            assert_eq!(rays, 2 * points.len());
        }
    }

    #[test]
    fn partial_or_nonfinite_hits_cannot_contribute_an_exit() {
        for missing in [-1., 1.] {
            for invalid in [None, Some(f32::NAN), Some(f32::INFINITY)] {
                let mut rays = 0;
                let result = penetration(0.04, 1., |sign| {
                    rays += 1;
                    if sign == missing { invalid } else { Some(0.02) }
                });
                assert_eq!(result, (0.04, None));
                assert_eq!(rays, 2);
            }
        }
        assert_eq!(penetration(0.04, 1., |_| None), (0., None));
        assert_eq!(penetration(0.04, 1., |s| Some(s * 0.02)), (0., None));
        assert_eq!(
            penetration(0.01, 2., |_| Some(0.02)),
            (0.01, Some([0.04, -0.04]))
        );
    }

    #[test]
    fn second_support_is_relative_to_the_limit_and_includes_ties() {
        let sample = |distances: &[f32]| Sample::from_hits(None, 0., 1, distances.iter().copied());
        assert_eq!(sample(&[-0.02, 0.03, 0.03]).second_delta, 0.);
        assert_eq!(sample(&[0., -0.02, -0.03]).second_delta, 0.02);
        assert_eq!(sample(&[-0.02, -0.03, 0.]).second_delta, 0.02);
    }

    fn shield() -> Obstacle {
        let half = Vec3::new(0.3, 0.12, 0.3);
        let mount = Pose {
            position: Vec3::new(0.04, -0.02, 0.12),
            rotation: Quat::from_rotation_z(0.5),
        };
        Obstacle::from_mount(
            Pose::default(),
            mount,
            Pose::default(),
            Bounds {
                lo: -half,
                hi: half,
            },
            0.75,
            2.,
        )
    }

    #[test]
    fn a_shield_uses_local_thickness_and_preserves_empty_corners() {
        // Two diamond faces, 24 mm apart in asset space. The much larger
        // box includes the room for a central boss and a projecting grip.
        let mut mesh = vec![];
        for y in [-0.012, 0.012] {
            let c = Vec3::Y * y;
            let x = Vec3::X * 0.3;
            let z = Vec3::Z * 0.3;
            mesh.extend([[c - x, c + z, c + x], [c - x, c - z, c + x]]);
        }
        let item = shield().with_mesh(Some(Arc::new(mesh)), true);
        let probe = |p| item.centre + item.rotation * (p * 1.5);
        assert_eq!(item.overlap(probe(Vec3::X), &|| panic!("outside box")), 0.);
        assert!(item.tree.get().is_none());
        assert_eq!(item.overlap(probe(Vec3::new(0.21, 0., 0.21)), &|| true), 0.);
        assert!(item.tree.get().unwrap().is_some());
        for sign in [-1f32, 1.] {
            let at = |y: f32| probe(Vec3::new(0.10, sign * y, 0.02));
            let indexed = || panic!("must reuse the same tree");
            assert_eq!(item.overlap(at(0.05), &indexed), 0.);
            assert!((item.overlap(at(0.004), &indexed) - 0.012).abs() < 1e-5);
        }
    }

    #[test]
    fn missing_bad_and_unfinished_obstacles_keep_the_box() {
        for mesh in [
            None,
            Some(Arc::new(vec![[Vec3::ZERO; 3]; 12])),
            Some(Arc::new(vec![[Vec3::NAN; 3]; 12])),
            Some(Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Z]; 12])),
        ] {
            let item = shield().with_mesh(mesh, true);
            assert!((item.overlap(item.centre, &|| true) - 0.18).abs() < 1e-5);
        }
        let item = shield().with_mesh(Some(Arc::new(vec![[Vec3::ZERO; 3]; 512])), true);
        assert!((item.overlap(item.centre, &|| false) - 0.18).abs() < 1e-5);
    }

    #[test]
    fn old_pose_must_clear_neighbours_on_both_faces() {
        let mut mesh = vec![];
        for z in [-0.04, 0.04] {
            let c = Vec3::Z * z;
            let x = Vec3::X * 0.02;
            let y = Vec3::Y * 0.02;
            mesh.extend([
                [c - x - y, c + x - y, c + x + y],
                [c - x - y, c + x + y, c - x + y],
            ]);
        }
        let hi = Vec3::new(0.02, 0.02, 0.04);
        let bow = Contact {
            index: 0,
            scale: 1.,
            source: Pose::default(),
            bounds: Bounds { lo: -hi, hi },
            normal: Vec3::Z,
            mesh: Some(&mesh),
        };
        for z in [-0.04, 0.04] {
            let neighbours = [Obstacle {
                centre: Vec3::Z * z,
                half: Vec3::new(0.04, 0.04, 0.01),
                ..Default::default()
            }];
            let clear = |position| {
                bow.clears(
                    Pose::default(),
                    Pose {
                        position,
                        ..Pose::default()
                    },
                    1.,
                    &neighbours,
                    || true,
                )
            };
            assert!(!clear(Vec3::ZERO));
            assert!(clear(Vec3::X * 0.10));
        }
    }

    #[test]
    fn finds_a_hip_behind_the_side_socket_and_avoids_a_neighbour() {
        // A lateral ray from the grip would miss a cylinder of radius 150 mm.
        let normal = Vec3::new(0.6, 0., 0.8);
        let tangent = normal.cross(Vec3::Y);
        let x = tangent * 0.009;
        let y = Vec3::Y * 0.009;
        let mesh = [[-x - y, x - y, x + y], [-x - y, x + y, y - x]];
        let half = x.abs() + y;
        let shape = Contact {
            index: 1,
            scale: 1.,
            normal: Vec3::Z,
            source: Pose::default(),
            bounds: Bounds {
                lo: -half,
                hi: half,
            },
            mesh: Some(&mesh),
        };
        let carrier = Carrier {
            scale: 1.,
            joint: &|name| {
                let position = match name {
                    "Dummy_Sheath_Hip_L" => Vec3::X * 0.16,
                    "Dummy_Sheath_Hip_R" => Vec3::NEG_X * 0.16,
                    "Spine2_M" => Vec3::Y * 0.2,
                    _ => return None,
                };
                Some((
                    1,
                    Pose {
                        position,
                        ..Pose::default()
                    },
                ))
            },
            surface: Some(&|p, n, lo, hi| {
                let cross = p.dot(tangent);
                let d = (0.15f32.powi(2) - cross * cross).sqrt() - p.dot(n);
                (lo..=hi).contains(&d).then_some(d)
            }),
        };
        let original = Pose {
            position: normal * 0.27,
            ..Pose::default()
        };
        let fit = shape
            .hip(&carrier, Pose::default(), original, true, &[], || true)
            .unwrap();
        assert!(fit.supports >= 3);
        assert!((fit.pose.position.length() - 0.1525).abs() < 0.001);
        let obstacle = Obstacle {
            centre: fit.pose.position,
            rotation: Quat::IDENTITY,
            half: Vec3::splat(0.018),
            ..Default::default()
        };
        let offset = shape
            .hip(
                &carrier,
                Pose::default(),
                original,
                true,
                &[obstacle],
                || true,
            )
            .unwrap();
        assert!(offset.overlap < 0.006);
        assert!(offset.pose.position.distance(fit.pose.position) >= 0.01);
        assert!(offset.pose.rotation.is_normalized());
        assert!((offset.gap - 0.0025).abs() < 1e-6);
        let no_cloth = Carrier {
            surface: None,
            ..carrier
        };
        assert!(
            shape
                .hip(&no_cloth, Pose::default(), original, true, &[], || true)
                .is_none()
        );
    }

    #[test]
    fn brings_both_sides_to_garment_and_respects_missing_data() {
        let a = Vec3::new(0., -0.1, -0.1);
        let b = Vec3::new(0., 0.1, -0.1);
        let c = Vec3::new(0., 0.1, 0.1);
        let mesh = [[a, b, c], [a, c, Vec3::new(0., -0.1, 0.1)]];
        let joint = |s: &str| {
            Some((
                0,
                Pose {
                    position: match s {
                        "Hip_L" => Vec3::X * 0.17,
                        "Hip_R" => Vec3::NEG_X * 0.17,
                        "Spine1_M" => Vec3::Y * 0.3,
                        _ => return None,
                    },
                    ..Pose::default()
                },
            ))
        };
        let carrier = Carrier {
            scale: 1.,
            joint: &joint,
            surface: Some(&|p, n, near, far| {
                let d = 0.16 - p.dot(n);
                (near..=far).contains(&d).then_some(d)
            }),
        };
        let shape = Contact {
            index: 1,
            scale: 1.,
            normal: Vec3::Z,
            source: Pose::default(),
            bounds: Bounds { lo: a, hi: c },
            mesh: Some(&mesh),
        };
        for left in [false, true] {
            for x in [0.24, 0.14] {
                let original = Pose {
                    position: Vec3::X * if left { x } else { -x },
                    ..Pose::default()
                };
                let fit = shape
                    .hip(&carrier, Pose::default(), original, left, &[], || true)
                    .unwrap();
                assert!((fit.pose.position.x.abs() - 0.1625).abs() < 1e-5);
                assert!(fit.supports >= 3);
                assert!(
                    shape
                        .hip(&carrier, Pose::default(), original, left, &[], || false)
                        .is_none()
                );
            }
        }
    }
}
