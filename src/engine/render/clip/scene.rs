//! Only the client thread inspects live components. A worker intersects owned
//! meshes in shield space. Render callbacks receive a validated frame snapshot.
use super::super::worker::Worker;
use super::{
    Identity, Plan,
    fragments::{Fragments, Layout, Vertices},
    surface::{Draws, Surface},
};
use crate::{
    engine::*,
    geometry::{DrawPart, Geometry, Mesh, SkipMesh, Verified},
    occlusion::clipping::{Budget, Frame, History, Projection, Reuse},
    runtime::Live,
};
use glam::Vec3;
use std::sync::{Arc, Mutex, OnceLock};

struct Shield {
    mesh: Mesh,
    axis: Vec3,
    surface: OnceLock<Option<Surface>>,
}
#[derive(Clone, Copy)]
enum Skip {
    Pending,
    NoSurface,
    Limit,
    Clear,
    NoLayout,
}
type ResultPlan = Result<Plan, Skip>;

#[derive(Clone)]
struct Cut {
    ranges: Arc<Draws>,
    vertices: Option<Arc<Vertices>>,
}
struct Pending {
    id: Identity,
    task: Arc<Task>,
    accepted: OnceLock<ResultPlan>,
    history: History,
}
impl Pending {
    fn plan(&self) -> Option<ResultPlan> {
        let result = self.task.answer.get()?;
        Some(
            self.accepted
                .get_or_init(|| {
                    result.clone().map(|cut| Plan {
                        identity: self.id.clone(),
                        serial: super::next_serial(),
                        ranges: cut.ranges,
                        fragments: cut.vertices.map(|v| Arc::new(Fragments::new(v))),
                    })
                })
                .clone(),
        )
    }
}

struct Task {
    part: Layout,
    shield: Arc<Shield>,
    mesh: Mesh,
    projection: Projection,
    answer: OnceLock<Result<Cut, Skip>>,
}
static SHIELD: Worker<Work> = Worker::new("VE shield", 16, Work::process);

pub(in crate::engine::render) fn close() -> Option<std::thread::JoinHandle<()>> {
    SHIELD.close()
}

struct Work {
    task: Arc<Task>,
    attributes: Arc<[[u8; 6]]>,
    streams: Arc<Vec<Vec<u8>>>,
}
impl Work {
    fn solve(&self) -> Result<Cut, Skip> {
        let t = &*self.task;
        let surface = t
            .shield
            .surface
            .get_or_init(|| Surface::build(&t.shield.mesh, t.shield.axis))
            .as_ref()
            .ok_or(Skip::NoSurface)?;
        let positions = t
            .mesh
            .get(t.part.first..t.part.first + t.part.count / 3)
            .ok_or(Skip::Limit)?;
        let mut ranges = surface
            .reject(positions, t.projection.relative, t.projection.bias)
            .ok_or(Skip::Limit)?;
        let fragments =
            Vertices::interpolate(&t.part, &self.streams, &ranges.vertices, &self.attributes)
                .map(Arc::new);
        if fragments.is_none()
            && ranges.ranges().iter().map(|s| s.count).sum::<u32>() == t.part.count as u32
        {
            return Err(if ranges.vertices.is_empty() {
                Skip::Clear
            } else {
                Skip::NoLayout
            });
        }
        ranges.vertices = Vec::new();
        Ok(Cut {
            ranges: Arc::new(ranges),
            vertices: fragments,
        })
    }
    fn process(self) {
        if Arc::strong_count(&self.task) > 1 {
            let answer = self.solve();
            if Arc::strong_count(&self.task) > 1 && !SHIELD.closed() {
                let _ = self.task.answer.set(answer);
            }
        }
    }

    fn queue(self) -> Result<(), Skip> {
        (SHIELD.prepare() && SHIELD.submit(self))
            .then_some(())
            .ok_or(Skip::Limit)
    }
}

struct Cached {
    lifetime: u64,
    shield: Arc<Shield>,
    tasks: Vec<Pending>,
    used: u64,
}
static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());
pub(super) fn reset() {
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).clear()
}
fn cover(
    cache: &mut Vec<Cached>,
    mesh: Mesh,
    axis: Vec3,
    frame: u64,
    lifetime: u64,
) -> Option<&mut Cached> {
    if let Some(i) = cache.iter().position(|c| {
        c.lifetime == lifetime
            && Arc::ptr_eq(&c.shield.mesh, &mesh)
            && c.shield.axis.dot(axis) > 0.99995
    }) {
        cache[i].used = frame;
        return cache.get_mut(i);
    }
    if cache.len() >= 12 {
        let (i, _) = cache
            .iter()
            .enumerate()
            .filter(|(_, c)| c.used != frame)
            .min_by_key(|(_, c)| c.used)?;
        cache.swap_remove(i);
    }
    cache.push(Cached {
        lifetime,
        shield: Arc::new(Shield {
            mesh,
            axis,
            surface: OnceLock::new(),
        }),
        tasks: Vec::new(),
        used: frame,
    });
    cache.last_mut()
}
impl Cached {
    fn select(
        &mut self,
        verified: &Verified<'_>,
        part: &DrawPart,
        lifetime: u64,
        projection: Projection,
    ) -> ResultPlan {
        let mut slot = self
            .tasks
            .iter()
            .position(|t| t.id.part.drawable == part.drawable);
        let mut prior = Err(Skip::Pending);
        if let Some(i) = slot {
            let pending = &mut self.tasks[i];
            let t = &pending.task;
            if pending.id.lifetime == lifetime
                && pending.id.part == *part
                && Arc::ptr_eq(&t.mesh, &verified.mesh)
            {
                match pending.history.observe(
                    self.used,
                    t.projection,
                    projection,
                    t.answer.get().is_some(),
                ) {
                    Reuse::Current => return pending.plan().unwrap_or(Err(Skip::Pending)),
                    Reuse::Waiting => return Err(Skip::Pending),
                    Reuse::Handoff => prior = pending.plan().unwrap_or(Err(Skip::Pending)),
                    Reuse::Replace => {}
                }
            }
        } else if self.tasks.len() >= 32 {
            // An overloaded shield cannot cancel unrelated draws in this
            // frame. Evict one unused slot only after queue admission.
            slot = Some(
                self.tasks
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.history.used != self.used)
                    .min_by_key(|(_, p)| p.history.used)
                    .map(|(i, _)| i)
                    .ok_or(Skip::Limit)?,
            );
        }
        let task = Arc::new(Task {
            part: Layout {
                first: part.first,
                count: part.count,
                stream: part.stream,
                stride: part.stride,
                width: part.width,
                split: part.position != 0,
            },
            shield: self.shield.clone(),
            mesh: verified.mesh.clone(),
            projection,
            answer: OnceLock::new(),
        });
        Work {
            task: task.clone(),
            attributes: part.attributes.clone(),
            streams: verified.streams.clone(),
        }
        .queue()?;
        let task = Pending {
            id: Identity {
                lifetime,
                part: part.clone(),
            },
            task,
            accepted: OnceLock::new(),
            history: History::new(self.used),
        };
        if let Some(i) = slot {
            self.tasks[i] = task
        } else {
            self.tasks.push(task)
        }
        prior
    }
}

#[derive(Default)]
struct Diagnostics {
    actors: usize,
    attachments: usize,
    missing: usize,
    unsupported: usize,
    replaced: usize,
    pending: usize,
    dropped: usize,
    expired: usize,
    no_surface: usize,
    ambiguous: usize,
    no_overlap: usize,
    budget: usize,
    parts: usize,
    cuts: usize,
    queued: usize,
    layout: usize,
}
impl Diagnostics {
    fn issue(&mut self, e: SkipMesh) {
        match e {
            SkipMesh::Missing => self.missing += 1,
            SkipMesh::Unsupported => self.unsupported += 1,
            SkipMesh::Replaced => self.replaced += 1,
            SkipMesh::InFlight => self.pending += 1,
            SkipMesh::Dropped => self.dropped += 1,
            SkipMesh::Expired => self.expired += 1,
        }
    }
    fn report(&self, frame: u64) {
        if (self.actors
            + self.attachments
            + self.missing
            + self.unsupported
            + self.replaced
            + self.pending
            + self.dropped
            + self.expired)
            > 0
            && (frame == 30 || frame == 120 || frame.is_multiple_of(720))
        {
            crate::log(format!(
                "Shield search frame={frame} paired={} skipped_mount={} no_mesh={} unsupported={} stale={} readback={} expired={} no_surface={} ambiguous={} no_cut={} over_budget={} tested={} partial={} pending={} layout={} dropped={}",
                self.actors,
                self.attachments,
                self.missing,
                self.unsupported,
                self.replaced,
                self.pending,
                self.expired,
                self.no_surface,
                self.ambiguous,
                self.no_overlap,
                self.budget,
                self.parts,
                self.cuts,
                self.queued,
                self.layout,
                self.dropped
            ));
        }
    }
}

pub(super) fn collect(
    w: World,
    live: &Live,
    geometry: &mut Geometry,
    mounts: &super::Scene,
) -> Vec<Plan> {
    let mut out = Vec::new();
    let mut budget = Budget::default();
    let mut stats = Diagnostics::default();
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|c| live.frame.saturating_sub(c.used) < 30);
    let mut seen = std::collections::HashSet::new();
    let mut ambiguous = std::collections::HashSet::new();
    for parts in mounts.groups() {
        let mut found = None;
        for shield in parts.iter().filter(|s| s.shield) {
            let Some((v, recipient)) = shield.checked(&w, live) else {
                stats.attachments += 1;
                continue;
            };
            let verified = match geometry.verified(v, recipient) {
                Ok(v) => v,
                Err(e) => {
                    stats.issue(e);
                    geometry.observe_draw(v, recipient, e);
                    continue;
                }
            };
            if found
                .as_ref()
                .is_none_or(|(_, mesh): &(_, Mesh)| mesh.len() < verified.primary.len())
            {
                found = Some((shield, verified.primary));
            }
        }
        let Some((shield, mesh)) = found else {
            continue;
        };
        let Some(parent) = shield.parent else {
            continue;
        };
        let Some(frame) = Frame::new(shield.model, shield.mount.q, parent.rotation) else {
            continue;
        };
        let Some(cached) = cover(&mut cache, mesh, frame.axis, live.frame, shield.lifetime())
        else {
            stats.no_surface += 1;
            continue;
        };
        stats.actors += 1;
        for weapon in parts.iter().filter(|v| !v.shield && !v.same_part(shield)) {
            let Some((v, recipient)) = weapon.checked(&w, live) else {
                continue;
            };
            let Some(projection) = frame.project(weapon.model) else {
                continue;
            };
            let verified = match geometry.verified(v, recipient) {
                Ok(v) => v,
                Err(e) => {
                    stats.issue(e);
                    geometry.observe_draw(v, recipient, e);
                    continue;
                }
            };
            for part in verified.parts {
                if !seen.insert(part.drawable) {
                    ambiguous.insert(part.drawable);
                    continue;
                }
                if !budget.admit(out.len(), part.count / 3) {
                    stats.budget += 1;
                    continue;
                }
                stats.parts += 1;
                match cached.select(&verified, part, weapon.lifetime(), projection) {
                    Ok(plan) => {
                        stats.cuts += usize::from(plan.fragments.is_some());
                        out.push(plan);
                    }
                    Err(Skip::Pending) => stats.queued += 1,
                    Err(Skip::NoSurface) => stats.no_surface += 1,
                    Err(Skip::Limit) => stats.budget += 1,
                    Err(Skip::Clear) => stats.no_overlap += 1,
                    Err(Skip::NoLayout) => stats.layout += 1,
                }
            }
        }
    }
    stats.ambiguous = ambiguous.len();
    stats.report(live.frame);
    if !ambiguous.is_empty() {
        out.retain(|plan| !ambiguous.contains(&plan.identity.part.drawable));
        for c in cache.iter_mut() {
            c.tasks
                .retain(|task| !ambiguous.contains(&task.id.part.drawable));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    #[test]
    fn missing_material_stream_keeps_the_crossing_triangle() {
        let shield = Arc::new(Shield {
            mesh: Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Y]]),
            axis: Vec3::Z,
            surface: OnceLock::new(),
        });
        let p = Vec3::splat(0.02);
        let task = Arc::new(Task {
            part: Layout {
                first: 0,
                count: 6,
                stream: 0,
                stride: 12,
                width: 2,
                split: false,
            },
            shield,
            mesh: Arc::new(vec![
                [p, p + Vec3::X * 0.1, p + Vec3::Y * 0.1],
                [p, p + Vec3::X, p + Vec3::Y],
            ]),
            projection: Projection {
                relative: Mat4::IDENTITY,
                bias: 0.001,
            },
            answer: OnceLock::new(),
        });
        let work = Work {
            task,
            attributes: Arc::from([[0, 1, 0, 0, 0, 3]]),
            streams: Arc::default(),
        };
        let cut = work.solve().ok().unwrap();
        assert!(cut.vertices.is_none());
        assert!(cut.ranges.intact().is_empty());
        assert_eq!(
            cut.ranges.ranges(),
            &[super::super::surface::Span { first: 3, count: 3 }]
        );
    }

    #[test]
    fn cached_poses_reuse_a_single_job_and_reject_replacements() {
        let part = DrawPart {
            object_slot: 0,
            attributes: Arc::from([[0u8, 1, 0, 0, 0, 3]]),
            vertices: 3,
            drawable: 54,
            model: 36,
            first: 1,
            stream: 0,
            position: 0,
            stride: 12,
            width: 2,
            vertex: 7,
            index: 8,
            count: 3,
        };
        let streams = Arc::new(vec![]);
        let panel = Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Y]]);
        let behind = [
            Vec3::splat(0.01),
            Vec3::new(0.1, 0.01, 0.01),
            Vec3::new(0.01, 0.1, 0.01),
        ];
        let mut verified = Verified {
            primary: panel.clone(),
            mesh: Arc::new(vec![[Vec3::ZERO; 3], behind]),
            parts: std::slice::from_ref(&part),
            streams: &streams,
        };
        let mut cache = vec![];
        let store = cover(&mut cache, panel.clone(), Vec3::Z, 1, 1).unwrap();
        let pose = Projection {
            relative: Mat4::IDENTITY,
            bias: 0.0005,
        };
        let run = |c: &mut Cached, v: &Verified<'_>| c.select(v, &part, 1, pose);
        assert!(matches!(run(store, &verified), Err(Skip::Pending)));
        let original = store.tasks[0].task.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while original.answer.get().is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for frame in 2..=361 {
            store.used = frame;
            let plan = run(store, &verified).ok().unwrap();
            assert!(plan.ranges.ranges().is_empty());
            assert!(Arc::ptr_eq(&original, &store.tasks[0].task));
        }
        // This pair missed a frame. A two-millimetre change while absent
        // cannot consume the previous answer as a motion bridge.
        store.used += 2;
        let shifted = Mat4::from_translation(Vec3::X * 0.002);
        assert!(matches!(
            store.select(
                &verified,
                &part,
                1,
                Projection {
                    relative: shifted,
                    bias: 0.0005
                }
            ),
            Err(Skip::Pending)
        ));
        assert!(!Arc::ptr_eq(&original, &store.tasks[0].task));
        verified.mesh = Arc::new((*verified.mesh).clone());
        assert!(matches!(run(store, &verified), Err(Skip::Pending)));
        assert!(!Arc::ptr_eq(&original, &store.tasks[0].task));
        let second = store.tasks[0].task.clone();
        assert!(matches!(
            store.select(&verified, &part, 2, pose),
            Err(Skip::Pending)
        ));
        assert!(!Arc::ptr_eq(&second, &store.tasks[0].task));
        assert_eq!(store.tasks[0].id.lifetime, 2);
        let instance = store.tasks[0].task.clone();
        let mut changed = part.clone();
        changed.attributes = Arc::from([[0u8, 1, 0, 0, 0, 3], [0, 2, 0, 0, 3, 2]]);
        assert!(matches!(
            store.select(&verified, &changed, 2, pose),
            Err(Skip::Pending)
        ));
        assert!(!Arc::ptr_eq(&instance, &store.tasks[0].task));
        // Fill this frame with different drawables on the same shield.
        for offset in 1..32 {
            let mut id = store.tasks[0].id.clone();
            id.part.drawable += offset;
            store.tasks.push(Pending {
                id,
                task: original.clone(),
                accepted: OnceLock::new(),
                history: History::new(store.used),
            });
        }
        let extra = DrawPart {
            drawable: part.drawable + 32,
            ..part.clone()
        };
        assert!(matches!(
            store.select(&verified, &extra, 2, pose),
            Err(Skip::Limit)
        ));
        assert_eq!(store.tasks.len(), 32);
        let keep = store.tasks[0].task.clone();
        store.tasks[2].history.used -= 1;
        assert!(matches!(
            store.select(&verified, &extra, 2, pose),
            Err(Skip::Pending)
        ));
        assert_eq!(store.tasks.len(), 32);
        assert_eq!(store.tasks[2].id.part.drawable, extra.drawable);
        assert!(Arc::ptr_eq(&keep, &store.tasks[0].task));
        let first = store.shield.clone();
        assert!(Arc::ptr_eq(
            &first,
            &cover(&mut cache, panel.clone(), Vec3::Z, 364, 1)
                .unwrap()
                .shield
        ));
        assert!(!Arc::ptr_eq(
            &first,
            &cover(&mut cache, panel, Vec3::Z, 364, 2).unwrap().shield
        ));
    }
}
