//! Triangle index for garment contact in the caller's local space.
use crate::{Bounds, longest};
use glam::Vec3;
use std::sync::Arc;
type Mesh = Arc<Vec<[Vec3; 3]>>;
#[derive(Clone, Copy)]
struct Node {
    bounds: Bounds,
    start: usize,
    end: usize,
    child: usize,
}
pub struct Tree {
    pub mesh: Mesh,
    indices: Vec<usize>,
    nodes: Vec<Node>,
}
/// Material point on an indexed triangle. Its barycentric coordinates
/// remain valid when the same garment is measured in a different pose.
#[derive(Clone, Copy)]
pub struct Hit {
    pub distance: f32,
    face: usize,
    barycentric: Vec3,
}
impl Hit {
    pub fn position(&self, mesh: &[[Vec3; 3]]) -> Option<Vec3> {
        let [a, b, c] = *mesh.get(self.face)?;
        let w = self.barycentric;
        Some(a * w.x + b * w.y + c * w.z)
    }
}
impl Tree {
    pub fn build(mesh: Mesh, budget: &impl Fn() -> bool) -> Option<Self> {
        if mesh.is_empty() || mesh.len() > 250_000 || !budget() {
            return None;
        }
        let mut tree = Self {
            indices: (0..mesh.len()).collect(),
            nodes: Vec::new(),
            mesh,
        };
        tree.split(0, tree.indices.len(), budget)?;
        Some(tree)
    }
    fn split(&mut self, first: usize, end: usize, budget: &impl Fn() -> bool) -> Option<usize> {
        if !budget() {
            return None;
        }
        let mut bounds = Bounds {
            lo: Vec3::splat(f32::INFINITY),
            hi: Vec3::splat(f32::NEG_INFINITY),
        };
        for (step, &i) in self.indices[first..end].iter().enumerate() {
            if step % 1024 == 0 && !budget() {
                return None;
            }
            for p in self.mesh[i] {
                if !p.is_finite() {
                    return None;
                }
                bounds.lo = bounds.lo.min(p);
                bounds.hi = bounds.hi.max(p);
            }
        }
        let index = self.nodes.len();
        self.nodes.push(Node {
            bounds,
            start: first,
            end,
            child: 0,
        });
        if end - first > 12 {
            let axis = longest(bounds.hi - bounds.lo);
            let half = (end - first) / 2;
            let order = |i: usize| {
                let t = self.mesh[i];
                t[0][axis] + t[1][axis] + t[2][axis]
            };
            self.indices[first..end]
                .select_nth_unstable_by(half, |&a, &b| order(a).total_cmp(&order(b)));
            self.split(first, first + half, budget)?;
            self.nodes[index].child = self.split(first + half, end, budget)?;
        }
        Some(index)
    }
    fn ray(&self, index: usize, from: Vec3, dir: Vec3, inv: Vec3, limit: f32, best: &mut Hit) {
        let n = self.nodes[index];
        // A ray on a parallel slab boundary can hit at any distance.
        // Multiplying the zero offset by a capped reciprocal clips it at zero.
        let mut a = (n.bounds.lo - from) * inv;
        let mut b = (n.bounds.hi - from) * inv;
        if !inv.is_finite() {
            let parallel = inv.abs().cmpeq(Vec3::INFINITY);
            if (parallel & (from.cmplt(n.bounds.lo) | from.cmpgt(n.bounds.hi))).any() {
                return;
            }
            a = Vec3::select(parallel, Vec3::NEG_INFINITY, a);
            b = Vec3::select(parallel, Vec3::INFINITY, b);
        }
        if a.max(b).min_element().min(limit) < a.min(b).max_element().max(best.distance) {
            return;
        }
        if n.child != 0 {
            self.ray(index + 1, from, dir, inv, limit, best);
            self.ray(n.child, from, dir, inv, limit, best);
            return;
        }
        for &i in &self.indices[n.start..n.end] {
            let [a, b, c] = self.mesh[i];
            let u = b - a;
            let v = c - a;
            let h = dir.cross(v);
            let det = u.dot(h);
            if det.abs() < 1e-10 {
                continue;
            }
            let rel = from - a;
            let s = rel.dot(h) / det;
            if !(0.0..=1.0).contains(&s) {
                continue;
            }
            let cross = rel.cross(u);
            let t = dir.dot(cross) / det;
            if t < 0. || s + t > 1. {
                continue;
            }
            let d = v.dot(cross) / det;
            if d <= limit && d > best.distance {
                *best = Hit {
                    distance: d,
                    face: i,
                    barycentric: Vec3::new(1. - s - t, s, t),
                };
            }
        }
    }

    pub fn surface(&self, from: Vec3, dir: Vec3, near: f32, far: f32) -> Option<f32> {
        self.hit(from, dir, near, far).map(|h| h.distance)
    }
    pub fn hit(&self, from: Vec3, dir: Vec3, near: f32, far: f32) -> Option<Hit> {
        let inv = dir.recip();
        let mut best = Hit {
            distance: near,
            face: usize::MAX,
            barycentric: Vec3::ZERO,
        };
        self.ray(0, from, dir, inv, far, &mut best);
        (best.distance > near).then_some(best)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_rays_keep_contacts_on_both_bounds() {
        let mesh = Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Y]]);
        let tree = Tree::build(mesh, &|| true).unwrap();
        for (point, depth) in [(Vec3::X, 1.), (Vec3::Y * 0.5, -1.)] {
            let from = point - Vec3::Z * depth;
            assert_eq!(tree.surface(from, Vec3::Z, -2., 2.), Some(depth));
        }
    }
    #[test]
    fn contact_tracks_a_deforming_triangle_at_the_same_material_point() {
        let mesh = Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Y]]);
        let tree = Tree::build(mesh, &|| true).unwrap();
        let p = Vec3::new(0.45, 0.20, 0.);
        let h = tree.hit(p, Vec3::Z, -1., 1.).unwrap();
        let moved = [[Vec3::ZERO, Vec3::X, Vec3::Y + Vec3::Z * 0.1]];
        assert!(h.position(&moved).unwrap().distance(p + Vec3::Z * 0.02) < 1e-6);
        assert!(h.position(&[]).is_none());
    }
}
