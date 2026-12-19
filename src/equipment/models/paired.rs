//! Re-evaluate the published pose using only its sampled body and retired
//! obstacle set. No socket, service, motion or engine state enters the replay.
use super::{Body, Budget, Carrier, Mesh, Piece, Pose, Vec3};
use std::{
    cell::RefCell,
    collections::{HashMap, hash_map::Entry},
    fmt::Write,
    time::{Duration, Instant},
};
use ve_fit::{
    Bounds,
    back::{Contact, Query},
    hip::{Fit, Obstacle, Prediction, Projection, Sample, Search, Witness},
};

type Result<T> = std::result::Result<T, &'static str>;

pub(in crate::equipment) struct Check {
    layout: u64,
    input: Result<Box<Pair>>,
}
struct Pair {
    shield: usize,
    neutral: Obstacle,
    hands: [Hand; 2],
    neighbours: Vec<Obstacle>,
}
struct Hand {
    parent: Pose,
    original: Pose,
    source: Pose,
    bounds: Bounds,
    mesh: Mesh,
    scale: f32,
    normal: Vec3,
    bone: i32,
    live: Option<Fit>,
}
impl Check {
    pub(super) fn new(
        layout: u64,
        pieces: &[Piece],
        body: &Body,
        original: (Pose, f32),
        same_outfit: bool,
    ) -> Self {
        Self {
            layout,
            input: Pair::capture(pieces, body, original, same_outfit).map(Box::new),
        }
    }
    pub(super) fn fail(&mut self, reason: &'static str) {
        if self.input.is_ok() {
            self.input = Err(reason);
        }
    }
    pub(super) fn record(
        &mut self,
        slot: usize,
        fit: Option<Fit>,
        complete: bool,
        unchanged: bool,
    ) {
        if !complete {
            self.fail("deadline");
        } else if !unchanged {
            self.fail("changed-input");
        } else if let Ok(input) = &mut self.input {
            input.hands[slot - 2].live = fit;
        }
    }
    pub(super) fn neighbours(&mut self, obstacles: Vec<Obstacle>) {
        if let Ok(input) = &mut self.input {
            input.neighbours = obstacles;
        }
    }
    pub(super) fn skipped(&self, reason: &'static str) -> String {
        record(self.layout, Err(reason), 0)
    }
    pub(in crate::equipment) fn report(self, body: Option<&Body>, budget: Budget) {
        // One comparison after all equipment work, within the original
        // window and its commit reserve. Never start a recovery pass.
        let start = Instant::now();
        let limit = start + Duration::from_millis(3);
        let result = self.input.and_then(|mut pair| {
            let body = body.ok_or("unavailable")?;
            let carrier = Carrier {
                scale: body.scale,
                joint: &|key| body.bone(key),
                surface: Some(&|p, n, lo, hi| body.hip_surface(p, n, lo, hi)),
            };
            pair.compare(&carrier, || {
                let now = Instant::now();
                now < limit && budget.available_at(now)
            })
        });
        let end = Instant::now();
        let result = result.and_then(|data| {
            (end < limit && budget.available_at(end))
                .then_some(data)
                .ok_or("deadline")
        });
        crate::log(record(self.layout, result, (end - start).as_micros()));
    }
}

fn record(layout: u64, result: Result<String>, elapsed: u128) -> String {
    let fields = match result {
        Ok(data) => format!(r#""status":"ok","verified":true,{data}"#),
        Err(reason) => format!(r#""status":"{reason}","verified":false"#),
    };
    format!(r#"VE paired layout={layout} data={{{fields},"elapsed_us":{elapsed}}}"#)
}

// One full branch: two hands, 19 ordinary poses and up to four
// projections, at most 5 × 5 garment probes per pose. Extra rays still
// query the body, without increasing the storage bound.
const MAX_RAYS: usize = 2 * (19 + 4) * 25;

fn sampled_surface(query: Query<'_>) -> impl Fn(Vec3, Vec3, f32, f32) -> Option<f32> + '_ {
    let rays = RefCell::new(HashMap::with_capacity(MAX_RAYS));
    move |p, n, near, far| {
        let values = [p.x, p.y, p.z, n.x, n.y, n.z, near, far];
        if !values.into_iter().all(f32::is_finite) {
            return query(p, n, near, far);
        }
        let key = values.map(f32::to_bits);
        let mut rays = rays.borrow_mut();
        let full = rays.len() == MAX_RAYS;
        match rays.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let value = query(p, n, near, far);
                if !full && value.is_none_or(f32::is_finite) {
                    entry.insert(value);
                }
                value
            }
        }
    }
}

impl Pair {
    fn capture(
        pieces: &[Piece],
        body: &Body,
        (original, scale): (Pose, f32),
        same_outfit: bool,
    ) -> Result<Self> {
        // A fresh contributor revision cannot inherit a previous solution.
        if same_outfit || !body.scale.is_finite() || body.scale <= 0. {
            return Err("changed-input");
        }
        if !(3..=4).contains(&pieces.len())
            || pieces.iter().enumerate().any(|(i, p)| {
                p.slot != i + 4 - pieces.len()
                    || p.b.mask
                    || p.hand() != (p.slot >= 2)
                    || p.b.shield != (p.slot == 1)
                    || body.pose(p.b.bone).is_none()
            })
        {
            return Err("invalid-layout");
        }
        if pieces
            .iter()
            .any(|p| p.generation.unwrap_or(0) == 0 || p.mesh.is_none())
        {
            return Err("missing-mesh");
        }
        let shield = pieces.len() - 3;
        let p = &pieces[shield];
        if p.b.plane.is_none()
            || p.b.scale != scale
            || p.b.mount.position != original.position + Vec3::Z * 0.04
            || !p.b.mount.rotation.abs_diff_eq(original.rotation, 1e-6)
        {
            return Err("changed-input");
        }
        let neutral = Obstacle::from_mount(
            body.pose(p.b.bone).ok_or("invalid-layout")?,
            original,
            p.source,
            p.bounds,
            scale,
            body.scale,
        );
        let hand = |p: &Piece| -> Result<Hand> {
            Ok(Hand {
                parent: body.pose(p.b.bone).ok_or("invalid-layout")?,
                original: p.b.mount,
                source: p.source,
                bounds: p.bounds,
                mesh: p.mesh.clone().ok_or("missing-mesh")?,
                scale: p.b.scale,
                normal: body.normal(),
                bone: p.b.bone,
                live: None,
            })
        };
        Ok(Self {
            shield,
            neutral,
            hands: [hand(&pieces[shield + 1])?, hand(&pieces[shield + 2])?],
            neighbours: Vec::new(),
        })
    }
    fn compare(&mut self, carrier: &Carrier, available: impl Fn() -> bool) -> Result<String> {
        // The sampled body is immutable for this comparison. Only its
        // garment rays can be shared. Each branch solves its own obstacles.
        let surface = sampled_surface(carrier.surface.ok_or("unavailable")?);
        let sampled = Carrier {
            surface: Some(&surface),
            ..*carrier
        };
        self.replay(&sampled, available)
    }
    fn replay(&mut self, carrier: &Carrier, available: impl Fn() -> bool) -> Result<String> {
        if self.neighbours.len() != self.shield + 2 {
            return Err("invalid-layout");
        }
        let offset = self.solve(carrier, &available)?;
        for (hand, measured) in self.hands.iter().zip(&offset) {
            let live = hand.live.ok_or("unavailable")?;
            let fit = measured.fit;
            if fit.pose != live.pose
                || fit.gap != live.gap
                || fit.supports != live.supports
                || fit.overlap != live.overlap
            {
                return Err("mismatch");
            }
        }
        // Only the rigid transform changes. Local triangles, projection axis,
        // source socket, dimensions, scale and their index remain identical.
        self.neighbours[self.shield].centre = self.neutral.centre;
        self.neighbours[self.shield].rotation = self.neutral.rotation;
        let neutral = self.solve(carrier, &available)?;
        let mut rows = Vec::new();
        for (i, (a, b)) in offset.iter().zip(neutral.iter()).enumerate() {
            let shift = a.fit.pose.position.distance(b.fit.pose.position) * 1000.;
            if !shift.is_finite() {
                return Err("unavailable");
            }
            rows.push(format!(
                r#"{{"slot":{},"offset":{},"neutral":{},"shift_mm":{shift}}}"#,
                i + 2,
                a.fields(carrier.scale, i == 0)?,
                b.fields(carrier.scale, i == 0)?
            ));
        }
        if !available() {
            return Err("deadline");
        }
        // Keep the complete row below the journal's 32 KiB pending
        // capacity, including the timestamp and the result envelope.
        let fields = format!(
            r#""shield_mm":40,"carrier_scale":{},"hands":[{}]"#,
            carrier.scale,
            rows.join(",")
        );
        (fields.len() <= 30 * 1024)
            .then_some(fields)
            .ok_or("size-limit")
    }
    fn solve(
        &mut self,
        carrier: &Carrier,
        available: &impl Fn() -> bool,
    ) -> Result<[Measurement; 2]> {
        let main = self.shield + 1;
        let first = self.hands[0].solve(
            carrier,
            false,
            &self.neighbours[..main],
            self.shield,
            available,
        )?;
        // Each branch supplies its own first hand to the second solve.
        let hand = &self.hands[0];
        let model = Obstacle::from_mount(
            hand.parent,
            first.fit.pose,
            hand.source,
            hand.bounds,
            hand.scale,
            carrier.scale,
        );
        self.neighbours[main].centre = model.centre;
        self.neighbours[main].rotation = model.rotation;
        let second =
            self.hands[1].solve(carrier, true, &self.neighbours, self.shield, available)?;
        Ok([first, second])
    }
}

struct Measurement {
    fit: Fit,
    shield: f32,
    main: f32,
    other: f32,
    search: Box<Search>,
    shield_index: usize,
}
impl Hand {
    fn solve(
        &self,
        carrier: &Carrier,
        left: bool,
        neighbours: &[Obstacle],
        shield: usize,
        available: &impl Fn() -> bool,
    ) -> Result<Measurement> {
        if !available() {
            return Err("deadline");
        }
        let result = Contact {
            index: self.bone,
            scale: self.scale,
            normal: self.normal,
            source: self.source,
            bounds: self.bounds,
            mesh: Some(self.mesh.as_slice()),
        }
        .hip_with_overlaps(
            carrier,
            self.parent,
            self.original,
            left,
            neighbours,
            available,
        );
        if !available() {
            return Err("deadline");
        }
        let (fit, search) = result.ok_or("unavailable")?;
        let maxima = &search.maxima;
        Ok(Measurement {
            fit,
            shield: maxima[shield],
            main: maxima.get(shield + 1).copied().unwrap_or(0.),
            other: maxima[..shield].iter().copied().fold(0f32, f32::max),
            search,
            shield_index: shield,
        })
    }
}
impl Measurement {
    fn fields(&self, scale: f32, main: bool) -> Result<String> {
        let f = self.fit;
        if !f.pose.position.is_finite()
            || !f.pose.rotation.is_normalized()
            || [f.gap, self.shield, self.other, self.main]
                .iter()
                .any(|v| !(v * 1000.).is_finite())
            || f.overlap != self.shield.max(self.other).max(self.main)
        {
            return Err("unavailable");
        }
        let selection = if f.overlap <= 0.006 * scale {
            "contact"
        } else {
            "crowded"
        };
        let mut out = format!(
            r#"{{"selection":"{selection}","xyz":{:?},"q":{:?},"gap_mm":{},"supports":{},"overlap_mm":{},"shield_mm":{},"other_mm":{},"main_mm":{}"#,
            f.pose.position.to_array(),
            f.pose.rotation.to_array(),
            f.gap * 1000.,
            f.supports,
            f.overlap * 1000.,
            self.shield * 1000.,
            self.other * 1000.,
            self.main * 1000.
        );
        if self.search.ordinary.overlap > 0.006 * scale {
            append_search(&mut out, &self.search, self.shield_index, main)?;
        }
        out.push('}');
        Ok(out)
    }
}

// The predictor can be replayed from these relative measurements alone.
// Each numeric input uses the f32 bits in metres or radians. Probe indices
// are ordinary integers. Rechecking a new pose still needs live surfaces.
fn append_inputs(out: &mut String, p: &Prediction) -> Result<()> {
    if p.clothing.len() > 25 || p.blocked.len() > 50 {
        return Err("size-limit");
    }
    let vector = |v: Vec3| v.to_array().map(f32::to_bits);
    write!(
        out,
        r#","prediction_bits":{{"normal":{:?},"along":{:?},"up":{:?},"scale":{},"axis":{:?},"min_cos":{},"angles":{:?},"support":{:?},"clothing":["#,
        vector(p.hip.normal), vector(p.hip.along), vector(p.hip.up), p.hip.scale.to_bits(),
        vector(p.axis), p.min_cos.to_bits(), p.angles.map(f32::to_bits), vector(p.support)
    ).map_err(|_| "unavailable")?;
    for (i, &(arm, d)) in p.clothing.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write!(out, "[{:?},{}]", vector(arm), d.to_bits()).map_err(|_| "unavailable")?;
    }
    out.push_str(r#"],"blocked":["#);
    for (i, &(probe, arm, exits)) in p.blocked.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write!(
            out,
            "[{probe},{:?},{:?}]",
            vector(arm),
            exits.map(f32::to_bits)
        )
        .map_err(|_| "unavailable")?;
    }
    out.push_str("]}");
    Ok(())
}

fn append_witness(out: &mut String, w: Witness) -> Result<()> {
    let mm = |v: f32| v * 1000.;
    let [axial, transverse, predicted, lift, predicted_lift] = [
        w.axial,
        w.transverse,
        w.predicted_axial,
        w.lift,
        w.predicted_lift,
    ]
    .map(mm);
    if ![axial, transverse, predicted, lift, predicted_lift]
        .into_iter()
        .chain(w.after.map(mm))
        .chain(w.before.into_iter().flatten().map(mm))
        .all(f32::is_finite)
    {
        return Err("unavailable");
    }
    write!(out, r#","witness":{{"probe":{},"before_mm":"#, w.probe).map_err(|_| "unavailable")?;
    match w.before {
        Some(ends) => write!(out, "{:?}", ends.map(mm)).map_err(|_| "unavailable")?,
        None => out.push_str("null"),
    }
    write!(out,
        r#","after_mm":{:?},"axial_mm":{axial:?},"transverse_mm":{transverse:?},"predicted_axial_mm":{predicted:?},"lift_mm":{lift:?},"predicted_lift_mm":{predicted_lift:?}}}"#,
        w.after.map(mm)
    ).map_err(|_| "unavailable")
}

// The near and far exits bound the union of the penetrating probes on
// the indicated obstacle. Distances follow its axis in scene millimetres.
fn append_search(out: &mut String, search: &Search, shield: usize, main: bool) -> Result<()> {
    let sample = |out: &mut String, value: Sample| -> Result<()> {
        let overlap = value.overlap * 1000.;
        let second = value.second_delta * 1000.;
        if !overlap.is_finite() || !second.is_finite() {
            return Err("unavailable");
        }
        write!(
            out,
            r#","supports":{},"second_delta_mm":{second},"overlap_mm":{overlap}"#,
            value.supports
        )
        .map_err(|_| "unavailable")?;
        if let Some(index) = value.obstacle {
            write!(out, r#","obstacle_slot":{}"#, index + 1 - shield).map_err(|_| "unavailable")?;
        }
        Ok(())
    };
    write!(
        out,
        r#","search":{{"ordinary":{{"index":{}"#,
        search.ordinary_index
    )
    .map_err(|_| "unavailable")?;
    sample(out, search.ordinary)?;
    if let Some(input) = &search.prediction {
        write!(out, r#","probe":{}"#, input.probe).map_err(|_| "unavailable")?;
    }
    out.push('}');
    if main && let Some(input) = &search.prediction {
        append_inputs(out, input)?;
    }
    if let Some(exits) = search.exits {
        let [near, far] = exits.map(|d| d * 1000.);
        if !near.is_finite() || !far.is_finite() {
            return Err("unavailable");
        }
        write!(out, r#","combined_exits_mm":[{near},{far}]"#).map_err(|_| "unavailable")?;
    }
    out.push_str(r#","projections":["#);
    for (i, step) in search.projections.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        let (status, hit) = match *step {
            Projection::NotTried => ("not-tried", None),
            Projection::NoStep => ("no-step", None),
            Projection::Duplicate => ("duplicate", None),
            Projection::Angle => ("angle", None),
            Projection::Garment => ("garment", None),
            Projection::Crowded(hit) => ("crowded", Some(hit)),
            Projection::Support(hit) => ("support", Some(hit)),
            Projection::Recheck(hit) => ("recheck", Some(hit)),
            Projection::Accepted(hit) => ("accepted", Some(hit)),
        };
        write!(out, r#"{{"status":"{status}","joint":{}"#, search.joint[i])
            .map_err(|_| "unavailable")?;
        if let Some(value) = hit {
            sample(out, value)?;
            if let Some(witness) = search.prediction.as_ref().and_then(|p| p.witnesses[i]) {
                append_witness(out, witness)?;
            }
        }
        out.push('}');
    }
    out.push_str("]}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::models::Binding;
    use serde_json::Value;
    use std::{cell::Cell, sync::Arc};

    fn sample(other: bool) -> (Body, Vec<Piece>, Pose) {
        let mut body = Body::default();
        body.scale = 1.;
        for (i, key) in ["Hip_L", "Hip_R", "Spine1_M", "Dummy_Sheath_Shield"]
            .iter()
            .enumerate()
        {
            let position = [
                Vec3::X * 0.17,
                Vec3::NEG_X * 0.17,
                Vec3::Y * 0.3,
                Vec3::ZERO,
            ][i];
            body.set_bone(
                key,
                i as i32,
                Pose {
                    position,
                    ..Pose::default()
                },
            );
        }
        // A 12 mm rim is clear within the ordinary range. At 52 mm
        // the stock still intersects it at maximum slide.
        let before = Pose {
            position: Vec3::NEG_Z * 0.088,
            ..Pose::default()
        };
        let pieces = (usize::from(!other)..4)
            .map(|slot| {
                let mut mesh = Vec::new();
                let (half, mount) = if slot < 2 {
                    let half = Vec3::new(0.3, 0.13, if slot == 0 { 0.16 } else { 0.1 });
                    for sign in [-1., 1.] {
                        let c = Vec3::Y * sign * half.y;
                        let x = Vec3::X * half.x;
                        let z = Vec3::Z * half.z;
                        mesh.extend([
                            [c - x - z, c + x - z, c + x + z],
                            [c - x - z, c + x + z, c - x + z],
                        ]);
                    }
                    (
                        half,
                        Pose {
                            position: if slot == 0 {
                                Vec3::ZERO
                            } else {
                                before.position + Vec3::Z * 0.04
                            },
                            ..Pose::default()
                        },
                    )
                } else {
                    // Both the clothing and neighbour projections need area.
                    let x = Vec3::X * 0.002;
                    let y = Vec3::Y * 0.006;
                    let z = Vec3::Z * 0.006;
                    for edge in [x, -x] {
                        mesh.extend([
                            [edge - y - z, edge + y - z, edge + y + z],
                            [edge - y - z, edge + y + z, edge - y + z],
                        ]);
                    }
                    (
                        x + y + z,
                        Pose {
                            position: Vec3::X * if slot == 2 { -0.2 } else { 0.2 },
                            ..Pose::default()
                        },
                    )
                };
                Piece {
                    slot,
                    family: ["Dagger", "Shield", "HandCrossbow", "HandCrossbow"][slot].into(),
                    key: ["Hip_L", "Shield", "Lower_R", "Lower_L"][slot].into(),
                    bounds: Bounds {
                        lo: -half,
                        hi: half,
                    },
                    mesh: Some(Arc::new(mesh)),
                    generation: Some((slot + 1) as u64),
                    b: Binding {
                        mount,
                        bone: 3,
                        shield: slot == 1,
                        scale: 1.,
                        plane: (slot == 1).then_some(mount),
                        ..Default::default()
                    },
                    ..Default::default()
                }
            })
            .collect();
        (body, pieces, before)
    }
    fn solve_real(
        other: bool,
        body: &Body,
        pieces: &[Piece],
        before: Pose,
        carrier: &Carrier,
    ) -> Pair {
        let mut pair = Pair::capture(pieces, body, (before, 1.), false).unwrap();
        for p in pieces {
            let parent = body.pose(p.b.bone).unwrap();
            let mut mount = p.b.mount;
            if p.hand() {
                let fit = Contact {
                    index: p.b.bone,
                    scale: 1.,
                    normal: body.normal(),
                    source: p.source,
                    bounds: p.bounds,
                    mesh: Some(p.mesh.as_ref().unwrap()),
                }
                .hip(
                    carrier,
                    parent,
                    mount,
                    p.slot == 3,
                    &pair.neighbours,
                    || true,
                )
                .unwrap();
                mount = fit.pose;
                pair.hands[p.slot - 2].live = Some(fit);
            }
            if p.slot != 3 {
                pair.neighbours.push(
                    Obstacle::from_mount(parent, mount, p.source, p.bounds, 1., 1.)
                        .with_mesh(p.mesh.clone(), p.b.shield),
                );
            }
        }
        assert_eq!(pair.shield, usize::from(other));
        pair
    }
    fn data(result: Result<String>) -> Value {
        let line = record(42, result, 311);
        serde_json::from_str(line.strip_prefix("VE paired layout=42 data=").unwrap()).unwrap()
    }

    #[test]
    fn ray_identity_includes_every_bit_and_a_missing_surface() {
        let calls = Cell::new(0);
        let direct = |_: Vec3, _: Vec3, lo: f32, _: f32| {
            calls.set(calls.get() + 1);
            if lo == -1. { None } else { Some(-0.) }
        };
        let sample = sampled_surface(&direct);
        let cast = |[x, y, z, a, b, c, lo, hi]: [f32; 8]| {
            sample(Vec3::new(x, y, z), Vec3::new(a, b, c), lo, hi)
        };
        let ray = [0f32, 0.1, 0.2, 0., 1., 0., -0.2, 0.3];
        for _ in 0..2 {
            assert_eq!(cast(ray).unwrap().to_bits(), (-0f32).to_bits());
        }
        assert_eq!(calls.get(), 1);
        for i in 0..ray.len() {
            let mut other = ray;
            other[i] = f32::from_bits(ray[i].to_bits() + 1);
            assert!(cast(other).is_some());
            assert!(cast(other).is_some());
            assert_eq!(calls.get(), i + 2);
        }
        let mut altered = ray;
        altered[0] = -0.;
        assert!(cast(altered).is_some());
        assert_eq!(calls.get(), 10);
        altered[6] = -1.;
        assert!(cast(altered).is_none());
        assert!(cast(altered).is_none());
        assert_eq!(calls.get(), 11);
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            altered[5] = invalid;
            let _ = cast(altered);
            let _ = cast(altered);
        }
        assert_eq!(calls.get(), 17);
        let new_sample = sampled_surface(&direct);
        assert!(new_sample(Vec3::new(0., 0.1, 0.2), Vec3::Y, -0.2, 0.3).is_some());
        assert_eq!(calls.get(), 18);
    }

    #[test]
    fn excess_rays_still_read_the_body_and_leave_the_first_branch_available() {
        let calls = Cell::new(0);
        let direct = |p: Vec3, _: Vec3, _: f32, _: f32| {
            calls.set(calls.get() + 1);
            Some(if p.x < 0. { f32::NAN } else { p.x })
        };
        let sample = sampled_surface(&direct);
        let cast = |x| sample(Vec3::X * x, Vec3::Y, -1., 1.).unwrap();
        for _ in 0..2 {
            assert!(cast(-1.).is_nan());
        }
        assert_eq!(calls.get(), 2);
        for i in 0..=MAX_RAYS {
            assert_eq!(cast(i as f32), i as f32);
        }
        assert_eq!(cast(0.), 0.);
        assert_eq!(cast(MAX_RAYS as f32), MAX_RAYS as f32);
        assert_eq!(calls.get(), MAX_RAYS + 4);
    }

    // Two layers with 16 × 16 cells on either side of the torso. Each
    // stock has five vertices per edge to exercise all 25 garment probes.
    fn layered(other: bool) -> (Body, Vec<Piece>, Pose) {
        let (mut body, mut pieces, before) = sample(other);
        let patch = |mesh: &mut Vec<[Vec3; 3]>, x, extent: f32, cells: usize| {
            let dy = Vec3::Y * (2. * extent / cells as f32);
            let dz = Vec3::Z * (2. * extent / cells as f32);
            for row in 0..cells {
                for col in 0..cells {
                    let a = Vec3::new(x, -extent, -extent) + dy * row as f32 + dz * col as f32;
                    mesh.extend([[a, a + dy, a + dy + dz], [a, a + dy + dz, a + dz]]);
                }
            }
        };
        let mut layers = Vec::new();
        for x in [-0.16, -0.13, 0.13, 0.16] {
            patch(&mut layers, x, 0.25, 16);
        }
        body.add_mesh(Arc::new(layers));
        for hand in pieces.iter_mut().filter(|p| p.hand()) {
            let mut stock = Vec::new();
            for x in [-0.002, 0.002] {
                patch(&mut stock, x, 0.006, 4);
            }
            hand.mesh = Some(Arc::new(stock));
        }
        (body, pieces, before)
    }

    fn measured(
        other: bool,
        fixture: &(Body, Vec<Piece>, Pose),
        reuse: bool,
    ) -> (String, usize, Duration) {
        let (body, pieces, before) = fixture;
        let calls = Cell::new(0);
        let carrier = Carrier {
            scale: body.scale,
            joint: &|key| body.bone(key),
            surface: Some(&|p, n, lo, hi| {
                calls.set(calls.get() + 1);
                body.hip_surface(p, n, lo, hi)
            }),
        };
        let mut pair = solve_real(other, body, pieces, *before, &carrier);
        calls.set(0);
        let start = Instant::now();
        // Keep clock reads in the timed path, including samples over 3 ms.
        let available = || {
            std::hint::black_box(Instant::now());
            true
        };
        let fields = if reuse {
            pair.compare(&carrier, available)
        } else {
            pair.replay(&carrier, available)
        }
        .unwrap();
        (fields, calls.get(), start.elapsed())
    }

    #[test]
    fn paired_fields_match_independent_queries_on_the_same_body() {
        for other in [false, true] {
            let fixture = layered(other);
            let (expected, total, _) = measured(other, &fixture, false);
            let (actual, used, _) = measured(other, &fixture, true);
            assert_eq!(actual, expected);
            assert!(used > 0 && used < total);
            let (again, next, _) = measured(other, &fixture, true);
            assert_eq!(again, expected);
            assert_eq!(next, used);
        }
    }

    #[test]
    fn relative_prediction_capture_is_bounded_and_preserves_the_measured_inputs() {
        let (body, pieces, original) = layered(false);
        let carrier = Carrier {
            scale: body.scale,
            joint: &|key| body.bone(key),
            surface: Some(&|p, n, lo, hi| body.hip_surface(p, n, lo, hi)),
        };
        let mut pair = solve_real(false, &body, &pieces, original, &carrier);
        let [mut main, off] = pair.solve(&carrier, &|| true).unwrap();
        let fields = |m: &Measurement, main| {
            serde_json::from_str::<Value>(&m.fields(body.scale, main).unwrap()).unwrap()
        };
        let row = fields(&main, true);
        assert!(
            fields(&off, false)["search"]
                .get("prediction_bits")
                .is_none()
        );
        let search = &row["search"];
        let encoded = &search["prediction_bits"];
        let raw = main.search.prediction.as_mut().unwrap();
        assert_eq!(search["ordinary"]["probe"], raw.probe);
        let vector = |value: &Value| {
            let bits: [u32; 3] = serde_json::from_value(value.clone()).unwrap();
            Vec3::from_array(bits.map(f32::from_bits))
        };
        assert_eq!(vector(&encoded["axis"]), raw.axis);
        assert_eq!(vector(&encoded["normal"]), raw.hip.normal);
        assert_eq!(vector(&encoded["support"]), raw.support);
        assert_eq!(
            encoded["angles"],
            serde_json::json!(raw.angles.map(f32::to_bits))
        );
        let stops = encoded["clothing"].as_array().unwrap();
        assert_eq!(stops.len(), raw.clothing.len());
        for (point, &(lever, d)) in stops.iter().zip(&raw.clothing) {
            assert_eq!(vector(&point[0]), lever);
            assert_eq!(point[1], d.to_bits());
        }
        let inside = encoded["blocked"].as_array().unwrap();
        assert_eq!(inside.len(), raw.blocked.len());
        for (point, &(id, lever, exits)) in inside.iter().zip(&raw.blocked) {
            assert_eq!(point[0], id);
            assert_eq!(vector(&point[1]), lever);
            assert_eq!(point[2], serde_json::json!(exits.map(f32::to_bits)));
        }
        for (i, hit) in raw.witnesses.iter().enumerate() {
            let value = &search["projections"][i]["witness"];
            if let Some(w) = hit {
                assert_eq!(value["probe"], w.probe);
                assert_eq!(value["before_mm"].is_null(), w.before.is_none());
                let exits: [f32; 2] = serde_json::from_value(value["after_mm"].clone()).unwrap();
                assert_eq!(exits, w.after.map(|d| d * 1000.));
            } else {
                assert!(value.is_null());
            }
        }
        raw.blocked.resize(51, raw.blocked[0]);
        assert_eq!(append_inputs(&mut String::new(), raw), Err("size-limit"));
    }

    #[test]
    fn a_new_penetration_has_no_prior_interval() {
        let mut hit = Witness {
            probe: 9,
            before: None,
            after: [0.018, -0.02],
            axial: 0.007,
            transverse: 0.03,
            predicted_axial: 0.006,
            lift: -0.001,
            predicted_lift: 0.,
        };
        let mut text = String::from(r#"{"slot":2"#);
        append_witness(&mut text, hit).unwrap();
        text.push('}');
        let row: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(row["witness"].get("before_mm"), Some(&Value::Null));
        assert_eq!(row["witness"]["lift_mm"], -1.);
        hit.lift = f32::NAN;
        assert!(append_witness(&mut String::new(), hit).is_err());
    }

    #[test]
    #[ignore = "release timing for the paired diagnostic on synthetic layered garments"]
    fn measured_garment_reuse() {
        let fixture = layered(false);
        let (expected, direct, _) = measured(false, &fixture, false);
        let (_, shared, _) = measured(false, &fixture, true);
        let bytes = record(u64::MAX, Ok(expected.clone()), 3000).len();
        assert!(bytes < 32 * 1024);
        eprintln!(
            "garment rays before={direct} shared={shared} capacity={MAX_RAYS} record_bytes={bytes}"
        );
        let mut times = [Vec::new(), Vec::new()];
        for n in 0..50 {
            for reuse in [n % 2 == 1, n % 2 == 0] {
                let (fields, _, elapsed) = measured(false, &fixture, reuse);
                assert_eq!(fields, expected);
                times[usize::from(reuse)].push(elapsed);
            }
        }
        for (label, mut samples) in ["direct", "shared"].into_iter().zip(times) {
            samples.sort_unstable();
            let inside = samples
                .iter()
                .filter(|v| **v < Duration::from_millis(3))
                .count();
            eprintln!(
                "{label} us p50={} p95={} max={} under_3ms={inside}/50",
                samples[24].as_micros(),
                samples[47].as_micros(),
                samples[49].as_micros()
            );
        }
    }

    #[test]
    fn only_the_shield_changes_and_each_arm_keeps_its_own_measurement() {
        for other in [false, true] {
            let (body, pieces, before) = sample(other);
            let carrier = Carrier {
                scale: 1.,
                joint: &|key| body.bone(key),
                surface: Some(&|p, n, _, _| Some(0.16 - p.dot(n))),
            };
            let solve = || solve_real(other, &body, &pieces, before, &carrier);
            let mut pair = solve();
            let live = pair.hands.each_ref().map(|p| p.live.unwrap().pose);
            let report = data(pair.compare(&carrier, || true));
            assert_eq!(report["status"], "ok", "{report}");
            assert_eq!(report["verified"], true);
            assert_eq!(report["hands"].as_array().unwrap().len(), 2);
            for i in 0..2 {
                let hand = &report["hands"][i];
                assert_eq!(hand["slot"], i + 2);
                assert_eq!(hand["offset"]["selection"], "crowded");
                let search = &hand["offset"]["search"];
                assert_eq!(search.get("prediction_bits").is_some(), i == 0);
                let ordinary = &search["ordinary"];
                assert!(ordinary["index"].as_u64().unwrap() < 19);
                assert_eq!(ordinary["overlap_mm"], hand["offset"]["overlap_mm"]);
                assert_eq!(ordinary["supports"], hand["offset"]["supports"]);
                assert!(ordinary["second_delta_mm"].as_f64().unwrap() >= 0.);
                assert!(ordinary["obstacle_slot"].as_u64().unwrap() <= i as u64 + 1);
                let exits = search["combined_exits_mm"].as_array().unwrap();
                assert_eq!(exits.len(), 2);
                assert!(exits[0].as_f64().unwrap() * exits[1].as_f64().unwrap() < 0.);
                let steps = search["projections"].as_array().unwrap();
                assert_eq!(steps.len(), 4);
                for step in steps {
                    match step["status"].as_str().unwrap() {
                        "crowded" => assert!(step["overlap_mm"].as_f64().unwrap() > 6.),
                        "support" => assert_eq!(step["supports"], 1),
                        "recheck" => assert!(step["supports"].as_u64().unwrap() >= 2),
                        "angle" | "garment" | "no-step" | "duplicate" => {
                            assert!(step.get("supports").is_none());
                            assert!(step.get("overlap_mm").is_none());
                        }
                        _ => panic!("inconsistent projection {step}"),
                    }
                }
                assert_eq!(hand["offset"]["main_mm"], 0.);
                assert_eq!(
                    hand["neutral"]["selection"],
                    if other { "crowded" } else { "contact" }
                );
                if other {
                    assert!(hand["neutral"]["other_mm"].as_f64().unwrap() > 6.);
                    assert_eq!(hand["shift_mm"], 0.);
                } else {
                    assert!(hand["offset"]["shield_mm"].as_f64().unwrap() > 6.);
                    assert_eq!(ordinary["obstacle_slot"], 1);
                    assert!(hand["neutral"].get("search").is_none());
                    assert!(hand["shift_mm"].as_f64().unwrap() > 0., "{hand}");
                }
                assert_eq!(pair.hands[i].live.unwrap().pose, live[i]);
            }
            let mut changed = solve();
            changed.hands[0].live.as_mut().unwrap().supports += 1;
            assert_eq!(changed.compare(&carrier, || true).unwrap_err(), "mismatch");
            let mut expired = solve();
            let calls = Cell::new(0);
            let denied = data(expired.compare(&carrier, || {
                calls.set(calls.get() + 1);
                calls.get() < 60
            }));
            assert_eq!(denied["status"], "deadline");
            assert_eq!(denied["verified"], false);
            assert!(denied.get("hands").is_none());
        }
    }

    #[test]
    fn projection_outcomes_keep_missing_and_measured_values_distinct() {
        let sample = Sample {
            obstacle: Some(0),
            overlap: 0.004,
            supports: 2,
            second_delta: 0.012,
        };
        let mut search = Search {
            ordinary: Sample {
                overlap: 0.014,
                ..sample
            },
            exits: Some([-0.014, 0.019]),
            joint: [false, true, true, false],
            projections: [
                Projection::Support(Sample {
                    supports: 1,
                    second_delta: 0.018,
                    ..sample
                }),
                Projection::Recheck(sample),
                Projection::Accepted(Sample {
                    obstacle: None,
                    overlap: 0.,
                    ..sample
                }),
                Projection::NotTried,
            ],
            ..Default::default()
        };
        let mut out = String::from(r#"{"slot":2"#);
        append_search(&mut out, &search, 1, true).unwrap();
        out.push('}');
        let report: Value = serde_json::from_str(&out).unwrap();
        let steps = &report["search"]["projections"];
        assert_eq!(steps[0]["status"], "support");
        assert_eq!(steps[0]["joint"], false);
        assert_eq!(steps[2]["joint"], true);
        assert_eq!(steps[0]["second_delta_mm"], 18.);
        assert_eq!(steps[1]["status"], "recheck");
        assert_eq!(steps[1]["obstacle_slot"], 0);
        assert_eq!(steps[2]["status"], "accepted");
        assert_eq!(steps[2]["overlap_mm"], 0.);
        assert!(steps[2].get("obstacle_slot").is_none());
        assert_eq!(steps[3]["status"], "not-tried");
        assert!(steps[3].get("overlap_mm").is_none());
        search.ordinary.second_delta = f32::NAN;
        assert!(append_search(&mut String::new(), &search, 1, true).is_err());
        search.ordinary.second_delta = 0.;
        search.exits = Some([f32::MAX, -0.1]);
        assert!(append_search(&mut String::new(), &search, 1, true).is_err());
    }

    #[test]
    fn skipped_pairs_follow_their_complete_layout() {
        let (body, pieces, before) = sample(false);
        for (published, reason) in [(true, "busy"), (false, "revoked")] {
            let mut lines = Vec::new();
            super::super::FitTrace {
                layout: 42,
                paired: Some(Check::new(42, &pieces, &body, (before, 1.), false)),
                rows: vec!["shield".into(), "main".into(), "off".into()],
            }
            .report(published, |row| lines.push(row));
            assert_eq!(lines.len(), 4);
            assert!(lines[2].starts_with("VE fit layout=42 index=2 total=3 "));
            assert_eq!(lines[3], record(42, Err(reason), 0));
        }
    }

    #[test]
    fn incomplete_and_changed_inputs_cannot_claim_a_pair() {
        let (body, mut pieces, original) = sample(false);
        let check =
            |pieces: &[Piece], same| Pair::capture(pieces, &body, (original, 1.), same).err();
        assert_eq!(check(&pieces, true), Some("changed-input"));
        assert_eq!(check(&pieces[..2], false), Some("invalid-layout"));
        pieces[1].generation = None;
        assert_eq!(check(&pieces, false), Some("missing-mesh"));
        pieces[1].generation = Some(4);
        pieces[0].b.mount.position.x = 0.001;
        assert_eq!(check(&pieces, false), Some("changed-input"));
        for reason in ["revoked", "busy", "unavailable"] {
            assert_eq!(data(Err(reason))["verified"], false);
        }
    }
}
