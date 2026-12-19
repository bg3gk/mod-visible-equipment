//! Clip original triangles in barycentric coordinates. A point is visible
//! if the projected shield has a hole there OR if any shield layer is in
//! front of it. Union these disjoint regions without filling openings.
use glam::{Mat4, Quat, Vec2, Vec3};

const SIDE: usize = 36;
const MAX_WORK: usize = 600_000;
const MAX_VERTICES: usize = 8192;
const MAX_POLYGONS: usize = 112;

struct Face {
    points: [Vec2; 3],
    edges: [Vec2; 3],
    depth: Vec3,
    lo: Vec2,
    hi: Vec2,
}

pub struct Surface {
    projection: Mat4,
    minimum: f32,
    faces: Vec<Face>,
    bins: Vec<Vec<u16>>,
}

#[derive(Clone, Copy)]
struct Poly {
    vertices: [Vec3; 12],
    len: usize,
}
const EMPTY: Poly = Poly {
    vertices: [Vec3::ZERO; 12],
    len: 0,
};
const TRI: Poly = {
    let mut poly = EMPTY;
    poly.vertices[0] = Vec3::X;
    poly.vertices[1] = Vec3::Y;
    poly.vertices[2] = Vec3::Z;
    poly.len = 3;
    poly
};
impl Poly {
    fn points(&self) -> &[Vec3] {
        &self.vertices[..self.len]
    }
    fn push(&mut self, v: Vec3) -> Option<()> {
        *self.vertices.get_mut(self.len)? = v;
        self.len += 1;
        Some(())
    }
    fn split(self, plane: Vec3) -> Option<(Self, Self)> {
        let (mut positive, mut negative) = (EMPTY, EMPTY);
        let mut a = self.vertices[self.len - 1];
        let mut da = a.dot(plane);
        for &b in self.points() {
            let db = b.dot(plane);
            if (da > 0. && db < 0.) || (da < 0. && db > 0.) {
                let t = da / (da - db);
                let cut = a + (b - a) * t;
                positive.push(cut)?;
                negative.push(cut)?;
            }
            if db >= 0. {
                positive.push(b)?;
            }
            if db <= 0. {
                negative.push(b)?;
            }
            a = b;
            da = db;
        }
        Some((positive, negative))
    }
    // A split on the seam between two adjacent triangles can leave a
    // zero-width polygon after rounding. Do not carry it to the next face.
    fn has_area(&self) -> bool {
        let p = self.vertices[0];
        (2..self.len).any(|i| {
            (self.vertices[i - 1] - p)
                .truncate()
                .perp_dot((self.vertices[i] - p).truncate())
                .abs()
                > 1e-7
        })
    }
    fn emit(&self, output: &mut Vec<Vec3>) {
        for i in 2..self.len {
            let a = self.vertices[0];
            let b = self.vertices[i - 1];
            let c = self.vertices[i];
            if (b - a).truncate().perp_dot((c - a).truncate()).abs() > 1e-7 {
                output.extend([a, b, c]);
            }
        }
    }
}

#[derive(Default)]
struct Region {
    left: Vec<Poly>,
    scratch: Vec<Poly>,
}
impl Region {
    fn reset(&mut self) {
        self.left.clear();
        self.left.push(TRI);
    }
    /// Subtract the intersection of all positive half-spaces. Each output
    /// polygon stays convex, so a fan is sufficient for triangulation.
    fn subtract(
        &mut self,
        planes: &[Vec3],
        mut keep: Option<&mut Vec<Vec3>>,
        budget: &mut usize,
    ) -> Option<()> {
        *budget = budget.checked_sub(self.left.len())?;
        self.scratch.clear();
        for &src in &self.left {
            if planes
                .iter()
                .any(|p| src.points().iter().all(|v| p.dot(*v) < 0.))
            {
                self.scratch.push(src);
                continue;
            }
            let mut part = src;
            for &p in planes {
                if part.points().iter().all(|v| p.dot(*v) >= 0.) {
                    continue;
                }
                let (inside, outside) = part.split(p)?;
                part = inside;
                if outside.has_area() {
                    self.scratch.push(outside);
                }
                if !part.has_area() {
                    break;
                }
            }
            if part.has_area()
                && let Some(out) = keep.as_mut()
            {
                part.emit(out);
            }
        }
        if self.scratch.len() > MAX_POLYGONS {
            return None;
        }
        std::mem::swap(&mut self.scratch, &mut self.left);
        Some(())
    }
}

#[derive(Default)]
struct Scratch {
    uncovered: Region,
    outside: Region,
    output: Vec<Vec3>,
    visited: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cut {
    Intact,
    Partial,
    Hidden,
}

fn rect(lo: Vec2, hi: Vec2) -> (usize, usize, usize, usize) {
    let a = lo.max(Vec2::ZERO).floor().as_uvec2();
    let b = hi.min(Vec2::splat((SIDE - 1) as f32)).floor().as_uvec2();
    (a.x as usize, b.x as usize, a.y as usize, b.y as usize)
}

impl Surface {
    pub fn build(mesh: &[[Vec3; 3]], normal: Vec3) -> Option<Self> {
        if !normal.is_normalized() || mesh.is_empty() || mesh.len() > 32768 {
            return None;
        }
        let q = Quat::from_rotation_arc(normal, Vec3::Z);
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        for &vertex in mesh.iter().flatten() {
            let p = q * vertex;
            if !p.is_finite() || p.abs().max_element() > 1000. {
                return None;
            }
            lo = lo.min(p);
            hi = hi.max(p);
        }
        let size = (hi - lo).truncate();
        if size.min_element() < 0.01 {
            return None;
        }
        let k = Vec2::splat((SIDE - 2) as f32) / size;
        let projection = Mat4::from_translation((Vec2::ONE - k * lo.truncate()).extend(0.))
            * Mat4::from_scale(k.extend(1.))
            * Mat4::from_quat(q);
        let mut faces = Vec::with_capacity(mesh.len());
        let mut bins = vec![Vec::new(); SIDE * SIDE];
        let mut budget = MAX_WORK;
        for tri in mesh {
            let [a, b, c] = tri.map(|p| projection.transform_point3(p));
            let [x, y, z] = [a, b, c].map(Vec3::truncate);
            let u = y - x;
            let v = z - x;
            let area = u.perp_dot(v);
            if area.abs() < 1e-7 {
                continue;
            }
            let slopes = Vec2::new(
                (b.z - a.z) * v.y - (c.z - a.z) * u.y,
                (c.z - a.z) * u.x - (b.z - a.z) * v.x,
            ) / area;
            let lo = x.min(y).min(z);
            let hi = x.max(y).max(z);
            let (x0, x1, y0, y1) = rect(lo, hi);
            budget = budget.checked_sub((x1 - x0 + 1) * (y1 - y0 + 1))?;
            for iy in y0..=y1 {
                for ix in x0..=x1 {
                    bins[iy * SIDE + ix].push(faces.len() as u16);
                }
            }
            faces.push(Face {
                points: [x, y, z],
                edges: [u, z - y, -v].map(|e| e.perp() * area.signum()),
                depth: slopes.extend(a.z - slopes.dot(x)),
                lo,
                hi,
            });
        }
        (!faces.is_empty()).then_some(Self {
            projection,
            minimum: lo.z,
            faces,
            bins,
        })
    }

    fn clip(
        &self,
        points: [Vec3; 3],
        index: u32,
        bias: f32,
        s: &mut Scratch,
        budget: &mut usize,
    ) -> Option<Cut> {
        let [a, b, c] = points;
        let lo = a.min(b).min(c);
        let hi = a.max(b).max(c);
        if hi.z <= self.minimum + bias
            || lo.truncate().max_element() >= SIDE as f32
            || hi.truncate().min_element() < 0.
        {
            return Some(Cut::Intact);
        }
        let (x0, x1, y0, y1) = rect(lo.truncate(), hi.truncate());
        s.uncovered.reset();
        s.outside.reset();
        s.output.clear();
        let mut covered = false;
        for row in y0..=y1 {
            for col in x0..=x1 {
                let list = &self.bins[row * SIDE + col];
                *budget = budget.checked_sub(list.len())?;
                for &face in list {
                    let n = face as usize;
                    if s.visited[n] == index {
                        continue;
                    }
                    s.visited[n] = index;
                    let f = &self.faces[n];
                    if hi.truncate().cmplt(f.lo).any() || lo.truncate().cmpgt(f.hi).any() {
                        continue;
                    }
                    let mut planes = [Vec3::ZERO; 4];
                    let mut inside = true;
                    for (j, plane) in planes.iter_mut().enumerate().take(3) {
                        *plane = Vec3::from_array(
                            points.map(|p| f.edges[j].dot(p.truncate() - f.points[j])),
                        );
                        if plane.max_element() < 0. {
                            inside = false;
                            break;
                        }
                    }
                    if !inside {
                        continue;
                    }
                    covered = true;
                    planes[3] = Vec3::from_array(
                        points.map(|p| f.depth.dot(p.truncate().extend(1.)) + bias - p.z),
                    );
                    if planes[3].max_element() >= 0. {
                        s.outside.subtract(&planes, Some(&mut s.output), budget)?;
                        if s.outside.left.is_empty() {
                            return Some(Cut::Intact);
                        }
                    }
                    if !s.uncovered.left.is_empty() {
                        s.uncovered.subtract(&planes[..3], None, budget)?;
                    }
                }
            }
        }
        if !covered {
            return Some(Cut::Intact);
        }
        for poly in &s.uncovered.left {
            poly.emit(&mut s.output);
        }
        if s.output.is_empty() {
            return Some(Cut::Hidden);
        }
        let area = s
            .output
            .as_chunks::<3>()
            .0
            .iter()
            .map(|[x, y, z]| (*y - *x).truncate().perp_dot((*z - *x).truncate()).abs())
            .sum::<f32>();
        if !area.is_finite() || area > 1.001 {
            return None;
        }
        Some(if area > 0.99999 {
            Cut::Intact
        } else {
            Cut::Partial
        })
    }
    pub fn reject(&self, mesh: &[[Vec3; 3]], to_shield: Mat4, bias: f32) -> Option<Draws> {
        if mesh.len() > 32768 || !to_shield.is_finite() || !(0.0001..=0.1).contains(&bias.abs()) {
            return None;
        }
        let proj = self.projection * to_shield;
        let mut scratch = Scratch {
            visited: vec![0; self.faces.len()],
            ..Default::default()
        };
        let mut budget = MAX_WORK;
        let mut cuts = Draws::default();

        for (i, tri) in mesh.iter().enumerate() {
            let points = tri.map(|p| proj.transform_point3(p));
            if points.iter().any(|p| !p.is_finite()) {
                return None;
            }
            let cut = self.clip(points, i as u32 + 1, bias, &mut scratch, &mut budget)?;
            if cut != Cut::Hidden {
                add(&mut cuts.visible, i)?;
                if cut == Cut::Partial {
                    if cuts.vertices.len() + scratch.output.len() > MAX_VERTICES {
                        return None;
                    }
                    cuts.vertices.extend(scratch.output.iter().map(|&p| (i, p)));
                } else {
                    add(&mut cuts.intact, i)?;
                }
            }
        }

        Some(cuts)
    }
}
const MAX_RUNS: usize = 1024;
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Span {
    pub first: u32,
    pub count: u32,
}
fn add(list: &mut Vec<Span>, triangle: usize) -> Option<()> {
    let first = (triangle * 3) as u32;
    if let Some(last) = list.last_mut()
        && last.first + last.count == first
    {
        last.count += 3;
    } else if list.len() < MAX_RUNS {
        list.push(Span { first, count: 3 });
    } else {
        return None;
    }
    Some(())
}
#[derive(Default)]
pub struct Draws {
    visible: Vec<Span>,
    intact: Vec<Span>,
    pub vertices: Vec<(usize, Vec3)>,
}
impl Draws {
    pub fn ranges(&self) -> &[Span] {
        &self.visible
    }
    pub fn intact(&self) -> &[Span] {
        &self.intact
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn panel(x0: f32, x1: f32, z: f32) -> [[Vec3; 3]; 2] {
        let [a, b, c, d] = [
            Vec3::new(x0, 0., z),
            Vec3::new(x1, 0., z),
            Vec3::new(x1, 1., z),
            Vec3::new(x0, 1., z),
        ];
        [[a, b, c], [c, d, a]]
    }
    fn face(x: f32, z: f32) -> [Vec3; 3] {
        [
            Vec3::new(x, 0.5, z),
            Vec3::new(x + 0.02, 0.5, z),
            Vec3::new(x, 0.52, z),
        ]
    }
    #[test]
    fn seam_inside_shared_panel_and_farthest_layer() {
        let mut mesh = panel(0., 1., 0.).to_vec();
        mesh.extend(panel(0., 1., 0.1));
        let surface = Surface::build(&mesh, Vec3::Z).unwrap();
        let triangles = [
            face(0.5, 0.05),
            face(0.5, 0.102),
            face(0.5, 0.1001),
            face(0.5, 0.2),
        ];
        let plan = surface.reject(&triangles, Mat4::IDENTITY, 0.001).unwrap();
        assert_eq!(
            plan.ranges(),
            &[Span { first: 0, count: 3 }, Span { first: 6, count: 3 }]
        );
        assert!(
            surface
                .reject(&triangles, Mat4::from_translation(Vec3::X), 0.001)
                .unwrap()
                .intact()
                == [Span {
                    first: 0,
                    count: 12
                }]
        );
    }
    #[test]
    fn a_gap_is_visible_even_if_all_corners_are_covered() {
        let mut mesh = panel(0., 0.49, 0.).to_vec();
        mesh.extend(panel(0.51, 1., 0.));
        let surface = Surface::build(&mesh, Vec3::Z).unwrap();
        let mut bridge = face(0.47, 1.);
        bridge[1].x = 0.54;
        let gap = surface.reject(&[bridge], Mat4::IDENTITY, 0.001).unwrap();
        assert_eq!(gap.ranges(), &[Span { first: 0, count: 3 }]); // intact fallback
        assert!(gap.intact().is_empty());
        assert!(!gap.vertices.is_empty());
        for (_, p) in gap.vertices {
            let x = Vec3::from_array(bridge.map(|v| v.x)).dot(p);
            assert!((0.48999..=0.51001).contains(&x));
        }
        assert!(
            surface
                .reject(&[face(0.7, 1.)], Mat4::IDENTITY, 0.001)
                .unwrap()
                .ranges()
                .is_empty()
        );
    }
    #[test]
    fn alternating_faces_preserve_exact_spans_until_the_draw_limit() {
        let surface = Surface::build(&panel(0., 1., 0.), Vec3::Z).unwrap();
        let triangles = [face(0.5, 1.), face(0.5, -1.)].repeat(MAX_RUNS + 1);
        let reject = |runs| surface.reject(&triangles[..2 * runs], Mat4::IDENTITY, 0.001);
        let plan = reject(MAX_RUNS).unwrap();
        assert_eq!(plan.ranges(), plan.intact());
        assert_eq!(plan.ranges().len(), MAX_RUNS);
        for (i, span) in plan.ranges().iter().enumerate() {
            assert_eq!((span.first, span.count), (6 * i as u32 + 3, 3));
        }
        assert!(reject(MAX_RUNS + 1).is_none());
    }
    #[test]
    fn crossing_depth_is_cut_but_not_the_hidden_side() {
        let surface = Surface::build(&panel(0., 1., 0.), Vec3::Z).unwrap();
        let tri = [
            Vec3::new(0.4, 0.4, -0.1),
            Vec3::new(0.6, 0.4, 0.102),
            Vec3::new(0.4, 0.6, 0.102),
        ];
        let result = surface.reject(&[tri], Mat4::IDENTITY, 0.001).unwrap();
        assert!(result.intact().is_empty());
        let mut area = 0.;
        for t in result.vertices.as_chunks::<3>().0 {
            let [x, y, z] = t.map(|(_, q)| q);
            for v in [x, y, z] {
                assert!((v.element_sum() - 1.).abs() < 1e-5);
                assert!(v.dot(Vec3::from_array(tri.map(|p| p.z))) <= 0.00101);
            }
            area += (y - x).truncate().perp_dot((z - x).truncate());
        }
        assert!((area - 0.25).abs() < 0.0001);
    }
    fn grid() -> Vec<[Vec3; 3]> {
        let mut shield = Vec::new();
        for row in 0..32 {
            for col in 0..32 {
                let x = col as f32 / 32.;
                let y = row as f32 / 32.;
                let dx = Vec3::new(1. / 32., 0., 0.);
                let dy = Vec3::new(0., 1. / 32., 0.);
                let p = Vec3::new(x, y, 0.);
                shield.extend([[p, p + dx, p + dy], [p + dy, p + dx, p + dx + dy]]);
            }
        }
        shield
    }
    #[test]
    fn narrow_face_across_many_seams_keeps_only_the_external_tip() {
        let panel = Surface::build(&grid(), Vec3::Z).unwrap();
        let a = Vec3::new(0.05, 0.2, 0.03);
        let tri = [
            a,
            a + Vec3::new(1., 0.6, 0.),
            a + Vec3::new(-0.04, 0.03, 0.),
        ];
        let plan = panel.reject(&[tri], Mat4::IDENTITY, 0.0005).unwrap();
        assert!(!plan.vertices.is_empty());
        let x = Vec3::from_array(tri.map(|p| p.x));
        for (_, point) in plan.vertices {
            assert!(x.dot(point) >= 0.99999);
        }
    }
    #[test]
    #[ignore = "manual synthetic geometry timing, no game or rendering API"]
    fn coverage_performance() {
        use std::{hint::black_box, time::Instant};
        let shield = grid();
        let weapon: Vec<_> = (0..5000)
            .map(|i| {
                face(
                    (i % 1024) as f32 / 1024.,
                    if i % 22 > 3 { 0.005 } else { -0.005 },
                )
            })
            .collect();
        let start = Instant::now();
        let surface = Surface::build(&shield, Vec3::Z).unwrap();
        let build = start.elapsed();
        let mut times = Vec::new();
        for i in 0..300 {
            let transform = Mat4::from_translation(Vec3::splat(i as f32 * 0.000001));
            let start = Instant::now();
            let plan = black_box(surface.reject(&weapon, transform, 0.001)).unwrap();
            times.push(start.elapsed());
            assert!(plan.ranges().len() <= MAX_RUNS);
        }
        times.sort();
        println!(
            "Shield 2048 faces, build={build:?}, weapon 5000 faces p50={:?} p95={:?}",
            times[150], times[285]
        );
    }
}
