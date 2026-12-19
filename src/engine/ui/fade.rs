//! Match per-camera opacity for props owned by VE. A native fade source and
//! the rendering set must agree. Release only entries and values we changed.
use super::State;
use crate::{
    engine::{ecs::ComponentState, *},
    visibility::fade::{Change, Fade, Sample, effective, requested},
};
use std::{collections::HashMap, mem::transmute};

#[repr(C)]
struct RenderSet {
    heads: Fixed<i32>,
    links: Array<i32>,
    keys: Array<Handle>,
}
const _: () = assert!(size_of::<RenderSet>() == 0x30);
impl RenderSet {
    fn valid(&self) -> bool {
        self.keys.valid(65536)
            && self.links.valid(65536)
            && self.keys.count == self.links.count
            && (self.heads.capacity == 0 || !self.heads.data.is_null())
            && self.heads.capacity < 524288
            && (self.keys.count == 0 || self.heads.capacity != 0)
    }
    fn index(&self, h: Handle) -> Option<usize> {
        unsafe { self.keys.view() }.iter().position(|&id| id == h)
    }
    fn insert(&mut self, h: Handle) -> bool {
        if self.keys.count >= 65536 {
            return false;
        }
        let mut iterator = [0u64; 4];
        let rva = build().fade.insert;
        unsafe {
            let insert: unsafe extern "system" fn(
                *mut RenderSet,
                *mut u64,
                *const Handle,
            ) -> usize = transmute(at(rva));
            insert(self, iterator.as_mut_ptr(), &h);
        }
        self.valid() && self.index(h).is_some()
    }
    fn remove(&mut self, h: Handle) {
        if let Some(i) = self.index(h) {
            let rva = build().fade.remove;
            unsafe {
                let remove: unsafe extern "system" fn(*mut RenderSet, u32) = transmute(at(rva));
                remove(self, i as u32);
            }
        }
    }
}

fn output(w: World, view: usize) -> Id {
    w.ty(if view == 0 {
        "ls::FadingView0Component"
    } else {
        "ls::FadingView1Component"
    })
}
fn registry(w: World, owner: &mut Handle, view: usize) -> *mut RenderSet {
    let ty = w.ty("ls::FadingEntitiesForRenderingSingletonComponent");
    if w.size(ty) != 2 * size_of::<RenderSet>() {
        return std::ptr::null_mut();
    }
    let mut sets = w.component::<RenderSet>(*owner, ty);
    if sets.is_null() {
        *owner = 0;
        w.each(ty, |h, _| *owner = h);
        sets = w.component::<RenderSet>(*owner, ty);
    }
    if sets.is_null() {
        return sets;
    }
    unsafe {
        let set = sets.add(view);
        if (*set).valid() {
            set
        } else {
            std::ptr::null_mut()
        }
    }
}
#[derive(Default, Copy, Clone)]
struct Camera {
    output: Option<Output>,
    timeline: Option<[Change; 2]>,
}
impl Camera {
    fn held(&self) -> bool {
        self.output.is_some() || self.timeline.is_some()
    }
}
#[derive(Copy, Clone)]
struct Output {
    created: bool,
    pending: bool,
    added: bool,
    alpha: Change,
    registry: Handle,
}

impl Output {
    fn published(&mut self, value: f32) {
        if !self.alpha.owns(value) {
            // A successor may own the output even on the same visual.
            self.created = false;
            self.added = false;
        }
        self.pending = false;
        self.alpha.original = self.alpha.baseline(value);
    }
}

struct Claim {
    target: props::FadeTarget,
    cameras: [Camera; 2],
}
impl Claim {
    fn matching(self, target: props::FadeTarget) -> Option<[Camera; 2]> {
        (self.target == target).then_some(self.cameras)
    }
}

#[derive(Default)]
pub(super) struct Fades {
    leases: HashMap<Handle, Claim>,
    owner: Handle,
}

impl World<'_> {
    pub(crate) fn fade_samples(self, source: Handle) -> [Sample; 2] {
        std::array::from_fn(|i| {
            let ty = output(self, i);
            if self.size(ty) != 8 {
                return Sample::Unknown;
            }
            match self.component_state(source, ty) {
                None | Some(ComponentState::Expired) => Sample::Unknown,
                Some(ComponentState::Absent) => Sample::Absent,
                Some(ComponentState::Present(ptr)) => {
                    Sample::checked(unsafe { *(ptr as *const f32) })
                }
            }
        })
    }
}

/// Only these two opacity fields participate in the timeline override.
/// Preserve an intervening native change to either field independently.
fn drive_timeline(
    w: World,
    h: Handle,
    view: usize,
    request: Option<f32>,
    claim: &mut Option<[Change; 2]>,
) -> bool {
    if request.is_none() && claim.is_none() {
        return false;
    }
    let ty = w.ty(if view == 0 {
        "ecl::TimelineFadeView0Component"
    } else {
        "ecl::TimelineFadeView1Component"
    });
    if w.size(ty) != 20 {
        return false;
    }
    let ptr = match w.component_state(h, ty) {
        Some(ComponentState::Present(ptr)) => ptr as *mut f32,
        Some(ComponentState::Expired | ComponentState::Absent) => {
            *claim = None;
            return false;
        }
        None => return false,
    };
    let mut current = unsafe { [*ptr, *ptr.add(3)] };
    let before = current;
    if let Some(previous) = claim.take() {
        for (value, field) in current.iter_mut().zip(previous) {
            field.restore(value);
        }
    }
    if let Some(value) = request {
        *claim = Some(current.map(|v| Change::first(v, value)));
        current = [value; 2];
    }
    for (index, offset) in [0, 3].into_iter().enumerate() {
        if before[index].to_bits() != current[index].to_bits() {
            unsafe { *ptr.add(offset) = current[index] };
        }
    }
    request.is_some()
}

impl Fades {
    pub fn collect(&mut self) {
        self.leases.retain(|h, c| c.target.registered(*h));
    }

    fn unclaim(&mut self, w: World, h: Handle, view: usize, lease: Output) -> Option<f32> {
        let ty = output(w, view);
        if w.size(ty) != 8 {
            return None;
        }
        let original = match w.component_state(h, ty)? {
            ComponentState::Expired => return None,
            ComponentState::Absent => 1.,
            ComponentState::Present(ptr) => {
                let value = unsafe { &mut *(ptr as *mut f32) };
                if !lease.alpha.restore(value) {
                    return Some(*value);
                }
                if lease.created {
                    w.remove(h, ty);
                }
                lease.alpha.original
            }
        };
        if lease.added
            && let Some(set) = unsafe { registry(w, &mut self.owner, view).as_mut() }
            && self.owner == lease.registry
        {
            set.remove(h);
        }
        Some(original)
    }

    fn set(
        &mut self,
        w: World,
        h: Handle,
        view: usize,
        request: f32,
        cinematic: bool,
        camera: &mut Camera,
    ) -> f32 {
        let ty = output(w, view);
        if w.size(ty) != 8 {
            return 0.;
        }
        let native = drive_timeline(
            w,
            h,
            view,
            cinematic.then_some(request),
            &mut camera.timeline,
        );
        let current = match w.component_state(h, ty) {
            Some(ComponentState::Present(ptr)) => Some(ptr as *mut f32),
            Some(ComponentState::Absent) => None,
            _ => return 0.,
        };
        if current.is_none()
            && let Some(lease) = camera.output
        {
            // The deferred constructor has already supplied the payload.
            // Do not enqueue it twice before ECS publishes the component.
            if lease.pending {
                return request.min(lease.alpha.written);
            }
            self.unclaim(w, h, view, lease);
            camera.output = None;
        }

        if request >= 1. && !native {
            let original = if let Some(lease) = camera.output.take() {
                self.unclaim(w, h, view, lease).unwrap_or(0.)
            } else {
                current.map_or(1., |ptr| unsafe { *ptr })
            };
            return effective(request, original, false);
        }
        if request >= 1. && current.is_none() {
            return 1.;
        }
        let (ptr, mut lease) = if let Some(ptr) = current {
            let value = unsafe { *ptr };
            let mut lease = camera.output.unwrap_or(Output {
                created: false,
                pending: false,
                added: false,
                alpha: Change::first(value, value),
                registry: self.owner,
            });
            lease.published(value);
            (ptr, lease)
        } else {
            let ptr = w.create(h, ty) as *mut f32;
            if ptr.is_null() {
                return request;
            }
            (
                ptr,
                Output {
                    created: true,
                    pending: true,
                    added: false,
                    alpha: Change::first(1., 1.),
                    registry: self.owner,
                },
            )
        };
        let value = effective(request, lease.alpha.original, native);
        if value < 1. {
            // Creation can move ECS storage. Resolve the rendering set last.
            if let Some(set) = unsafe { registry(w, &mut self.owner, view).as_mut() } {
                if lease.registry != self.owner {
                    lease.registry = self.owner;
                    lease.added = false;
                }
                if set.index(h).is_none() {
                    lease.added = set.insert(h);
                }
            }
        } else if lease.added
            && let Some(set) = unsafe { registry(w, &mut self.owner, view).as_mut() }
            && self.owner == lease.registry
        {
            set.remove(h);
            lease.added = false;
        }
        unsafe { *ptr = value };
        lease.alpha.written = value;
        camera.output = Some(lease);
        value
    }
}

impl State {
    pub fn sync_fade(&mut self, w: World, owned: Handle, source: Handle, cinematic: bool) {
        self.sync_visible(w, owned, source, cinematic, [true; 2]);
    }
    pub(in crate::engine) fn sync_visible(
        &mut self,
        w: World,
        owned: Handle,
        source: Handle,
        cinematic: bool,
        views: [bool; 2],
    ) -> Option<Fade> {
        if !valid(source) || owned == source {
            return None;
        }
        let target = props::fade_target(w, owned)?;
        let attached = w.displayed(source).is_some_and(|v| target.shares_scene(v));
        let actor = w.fade_samples(source);
        let request = requested(actor.map(Sample::opacity), attached, views);
        let mut cameras = self
            .fades
            .leases
            .remove(&owned)
            .and_then(|c| c.matching(target))
            .unwrap_or_default();
        // Observe a deferred constructor before this frame's opacity update.
        // A moving fade can already request a different value on this frame.
        #[cfg(feature = "fx-trace")]
        let before = cameras
            .iter()
            .any(|c| c.output.is_some_and(|o| o.pending))
            .then(|| w.fade_samples(owned));
        let alpha = std::array::from_fn(|i| {
            self.fades
                .set(w, owned, i, request[i], cinematic, &mut cameras[i])
        });
        if cameras.iter().any(Camera::held) {
            self.fades.leases.insert(owned, Claim { target, cameras });
        }
        Some(Fade {
            alpha,
            #[cfg(feature = "fx-trace")]
            before,
            #[cfg(feature = "fx-trace")]
            actor,
            #[cfg(feature = "fx-trace")]
            attached,
        })
    }

    pub fn release_fade(&mut self, w: World, owned: Handle) {
        let Some(claim) = self.fades.leases.remove(&owned) else {
            return;
        };
        let Some(target) = props::fade_target(w, owned) else {
            return;
        };
        let Some(cameras) = claim.matching(target) else {
            return;
        };
        for (view, mut camera) in cameras.into_iter().enumerate() {
            drive_timeline(w, owned, view, None, &mut camera.timeline);
            if let Some(output) = camera.output {
                self.fades.unclaim(w, owned, view, output);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_cannot_reclaim_a_native_successor() {
        let mut lease = Output {
            created: true,
            pending: true,
            added: true,
            registry: 1,
            alpha: Change::first(1., 0.),
        };
        lease.published(0.);
        assert!(lease.added && lease.created && !lease.pending);
        assert_eq!(lease.alpha.original, 1.);
        lease.published(0.45);
        assert!(!lease.added && !lease.created);
        assert_eq!(lease.alpha.original, 0.45);
        lease.alpha.written = 0.1;
        lease.published(0.1);
        assert_eq!(lease.alpha.original, 0.45);
        assert!(!lease.added && !lease.created);
    }

    #[test]
    fn a_reused_handle_cannot_restore_a_different_target() {
        let id = props::FadeTarget::fixture;
        let target = id(1, 2, 3, 4, 5);
        let claim = || Claim {
            target,
            cameras: Default::default(),
        };
        assert!(claim().matching(target).is_some());
        for replacement in [
            id(2, 2, 3, 4, 5),
            id(1, 1, 3, 4, 5),
            id(1, 2, 2, 4, 5),
            id(1, 2, 3, 3, 5),
            id(1, 2, 3, 4, 4),
        ] {
            assert!(claim().matching(replacement).is_none());
        }
    }
}
