//! Conservative clipping on the two validated, single-instance BG3 indexed
//! paths. Source models, vertex attributes and GPU resources stay untouched.
//! No commands are intercepted until the loader explicitly calls install().

mod caller;
mod dx;
mod fragments;
use crate::engine::builds::draw as profile;
mod scene;
pub(super) use scene::close;
mod skin;
use crate::{
    engine::{
        World, at, field,
        hooks::{DRAW, Point},
    },
    geometry::{DrawPart, Geometry},
    occlusion::Scene,
    runtime::Live,
};
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
    },
    time::{Duration, Instant},
};
use surface::Draws;
use ve_fit::surface;

#[derive(Clone)]
struct Identity {
    lifetime: u64,
    part: DrawPart,
}

fn next_serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Relaxed)
}
#[derive(Clone)]
struct Plan {
    serial: u64,
    identity: Identity,
    ranges: Arc<Draws>,
    fragments: Option<Arc<fragments::Fragments>>,
}
struct Snapshot {
    published: Instant,
    plans: Vec<Plan>,
}

static PLANS: RwLock<Option<Snapshot>> = RwLock::new(None);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static SPLIT_HITS: AtomicUsize = AtomicUsize::new(0);
static SOURCE: AtomicUsize = AtomicUsize::new(0);
static CUT_HITS: AtomicUsize = AtomicUsize::new(0);
static HITS: AtomicUsize = AtomicUsize::new(0);
static HIDDEN: AtomicUsize = AtomicUsize::new(0);
static PUBLISHED: AtomicUsize = AtomicUsize::new(0);
static REPORTS: AtomicUsize = AtomicUsize::new(0);
static PROBE: AtomicUsize = AtomicUsize::new(0);
static REPORTED: AtomicBool = AtomicBool::new(false);
static INSTANCES: AtomicUsize = AtomicUsize::new(0);

fn note(flag: usize) {
    if !REPORTED.load(Relaxed) && PROBE.load(Relaxed) & flag == 0 {
        PROBE.fetch_or(flag, Relaxed);
    }
}

pub fn reset() {
    ACTIVE.store(false, Release);
    *PLANS.write().unwrap_or_else(|e| e.into_inner()) = None;
    scene::reset();
    dx::reset();
    crate::geometry::dx_reset();
    REPORTS.store(0, Relaxed);
    REPORTED.store(false, Relaxed);
}
pub fn update(world: World, live: &Live, geometry: &mut Geometry, mounts: &Scene) {
    if !DRAW.active() || crate::geometry::device_lost() {
        return;
    }
    let plans = scene::collect(world, live, geometry, mounts);
    let empty = plans.is_empty();
    if !empty {
        PUBLISHED.fetch_add(plans.len(), Relaxed);
    }
    *PLANS.write().unwrap_or_else(|e| e.into_inner()) = if empty {
        None
    } else {
        Some(Snapshot {
            published: Instant::now(),
            plans,
        })
    };
    ACTIVE.store(!empty, Release);
    if live.frame.is_multiple_of(60)
        && (REPORTS.load(Relaxed) < 8 || live.frame.is_multiple_of(720))
    {
        let published = PUBLISHED.swap(0, Relaxed);
        let cuts = CUT_HITS.swap(0, Relaxed);
        let split = SPLIT_HITS.swap(0, Relaxed);
        let source = SOURCE.swap(0, Relaxed);
        let hits = HITS.swap(0, Relaxed);
        let hidden = HIDDEN.swap(0, Relaxed);
        let instanced = INSTANCES.swap(0, Relaxed);
        let trace = PROBE.swap(0, Relaxed);
        if published > 0 && hits == 0 && !REPORTED.swap(true, Relaxed) {
            let stages = [
                "direct",
                "single",
                "multiple",
                "object",
                "expired",
                "buffer-mismatch",
                "pass-mismatch",
                "identity-mismatch",
                "busy",
                "inactive-commands",
            ];
            let seen: Vec<_> = stages
                .iter()
                .enumerate()
                .filter_map(|(i, s)| (trace & (1 << i) != 0).then_some(*s))
                .collect();
            crate::log(format!("Shield draw miss observed={seen:?}"));
        }
        if published > 0 || hits > 0 {
            REPORTS.fetch_add(1, Relaxed);
            crate::log(format!(
                "Shield draw ranges plans={published} hits={hits} rejected_faces={hidden} instanced={instanced} partial_draws={cuts} two_stream_draws={split} source_faces={source}"
            ))
        }
    }
}

// The registry contains immutable identities and index ranges. A render
// thread never visits ECS components, character sockets or cached pointers.
fn select(model: usize, buffer: usize, object: usize, context: usize) -> Option<Plan> {
    if !ACTIVE.load(Acquire) || context == 0 || model == 0 || object == 0 || buffer == 0 {
        return None;
    }
    let Ok(lock) = PLANS.try_read() else {
        note(256);
        return None;
    };
    let snapshot = lock.as_ref()?;
    let plan = snapshot
        .plans
        .iter()
        .find(|p| p.identity.part.drawable == object)?
        .clone();
    note(8);
    if snapshot.published.elapsed() > Duration::from_millis(100) {
        note(16);
        return None;
    }
    if unsafe { field::<usize>(context, 0) } != buffer {
        note(32);
        return None;
    }
    if !allowed(context) {
        note(64);
        return None;
    }
    if !plan.identity.part.matches(object, model) {
        note(128);
        return None;
    }
    Some(plan)
}

fn allowed(context: usize) -> bool {
    unsafe {
        matches!(
            (field::<u32>(context, 8), field::<u16>(context, 12)),
            (1, 8) | (0x800, 16) | (2, 32)
        )
    }
}

pub fn install() -> bool {
    if DRAW.active() {
        return true;
    }
    let Some(proof) = profile::active() else {
        return false;
    };
    let (hook, instance) = if proof.indexed == 0 {
        (
            direct::<false> as *const () as usize,
            batch::<false> as *const () as usize,
        )
    } else {
        (
            direct::<true> as *const () as usize,
            batch::<true> as *const () as usize,
        )
    };
    if !caller::prepare(hook, instance) {
        return false;
    }
    let mut points = vec![Point::call(
        "renderer.draw.single",
        proof.site,
        proof.draw,
        hook,
    )];
    if proof.indexed == 0 {
        let Some(point) = dx::point() else {
            return false;
        };
        points.push(point);
    }
    for &site in proof.instance_sites {
        points.push(Point::call(
            "renderer.draw.batch",
            site,
            proof.instance_draw,
            instance,
        ));
    }
    skin::declare(proof, &mut points);
    if !DRAW.register(points) {
        return false;
    }
    for &site in proof.instance_sites {
        crate::log(format!(
            "Shield single-instance batch site verified {site:x}"
        ));
    }
    crate::log("Shield single-instance draw site verified");
    true
}

// A model is only a cheap negative filter. Multiple drawables may use
// the same model. Selection still needs a verified caller and live buffers.
fn candidate(model: usize, buffer: usize) -> bool {
    if !DRAW.active()
        || !ACTIVE.load(Acquire)
        || crate::geometry::device_lost()
        || model == 0
        || buffer == 0
    {
        return false;
    }
    let Ok(snapshot) = PLANS.try_read() else {
        note(256);
        return false;
    };
    snapshot
        .as_ref()
        .is_some_and(|s| s.plans.iter().any(|p| p.identity.part.model == model))
}

// RtlCaptureContext must run in the registered entry. A helper function
// could introduce an extra frame in unoptimized builds.
macro_rules! submit {
    ($vk:ident, $model:ident, $buffer:ident, $count:expr) => {{
        let profile = if $vk { &profile::VK } else { &profile::DX11 };
        let count: Option<u32> = $count;
        let batch = count.is_some();
        let args = if count.is_none_or(|n| n == 1) && candidate($model, $buffer) {
            let mut captured = caller::Capture::default();
            unsafe {
                windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureContext(
                    &raw mut captured.0,
                );
                caller::arguments(&mut captured, profile, batch)
            }
        } else {
            None
        };
        let Some(plan) = (unsafe { ranges(profile, $model, $buffer, count, args, at) }) else {
            return;
        };
        if $vk {
            vk_submit($buffer, batch, &plan);
        } else {
            dx_submit($buffer, batch, &plan);
        }
    }};
}

#[inline(never)]
unsafe extern "system" fn direct<const VK: bool>(model: usize, buffer: usize) {
    submit!(VK, model, buffer, None)
}

#[inline(never)]
unsafe extern "system" fn batch<const VK: bool>(model: usize, buffer: usize, count: u32) {
    submit!(VK, model, buffer, Some(count))
}

fn recorded(plan: &Plan, batch: bool) {
    if plan.identity.part.position != 0 {
        SPLIT_HITS.fetch_add(1, Relaxed);
        SOURCE.store(plan.identity.part.count / 3, Relaxed);
    }
    let kept: u32 = plan.ranges.ranges().iter().map(|r| r.count).sum();
    if batch {
        INSTANCES.fetch_add(1, Relaxed);
    }
    HITS.fetch_add(1, Relaxed);
    HIDDEN.fetch_add(
        ((plan.identity.part.count as u32 - kept) / 3) as usize,
        Relaxed,
    );
}

// Only the validated single-object path can replace a draw. All other
// paths forward the exact arguments once, before any packet is emitted.
// The resolver must supply the native functions for this verified image.
unsafe fn ranges(
    profile: &profile::Profile,
    model: usize,
    buffer: usize,
    count: Option<u32>,
    args: Option<(usize, usize)>,
    resolve: impl Fn(u32) -> usize,
) -> Option<Plan> {
    if DRAW.active() && ACTIVE.load(Acquire) && !crate::geometry::device_lost() {
        note(match count {
            None => 1,
            Some(1) => 2,
            Some(_) => 4,
        });
        if count.is_none_or(|n| n == 1)
            && let Some((object, context)) = args
            && let Some(mut plan) = select(model, buffer, object, context)
        {
            if plan.identity.part.position != 0 && !skin::ready(plan.serial, context) {
                plan.fragments = None;
            }
            return Some(plan);
        }
    }
    if let Some(count) = count {
        let original: unsafe extern "system" fn(usize, usize, u32) =
            unsafe { std::mem::transmute(resolve(profile.instance_draw)) };
        unsafe { original(model, buffer, count) }
    } else {
        let original: unsafe extern "system" fn(usize, usize) =
            unsafe { std::mem::transmute(resolve(profile.draw)) };
        unsafe { original(model, buffer) }
    }
    None
}

fn dx_packet(first: u32, count: u32, batch: bool) -> [u32; 6] {
    if batch {
        [0x29, 0, 1, first, count, 0]
    } else {
        [0x28, first, count, 0, 0, 0]
    }
}

fn dx_submit(buffer: usize, batch: bool, plan: &Plan) {
    let split = plan
        .fragments
        .as_ref()
        .is_some_and(|data| dx::send(buffer, &plan.identity.part, data.clone()));
    let spans = if split {
        plan.ranges.intact()
    } else {
        plan.ranges.ranges()
    };
    for r in spans {
        if dx_send(buffer, r.first, r.count, batch).is_none() {
            return;
        }
    }
    recorded(plan, batch);
}

// The command arena owns each packet until deferred execution.
fn dx_send(buffer: usize, first: u32, count: u32, batch: bool) -> Option<usize> {
    let allocate: unsafe extern "system" fn(usize, usize, usize) -> *mut u32 =
        unsafe { std::mem::transmute(at(profile::DX11.prepare)) };
    let words = if batch { 6 } else { 4 };
    let packet = unsafe { allocate(buffer + 8, words * 4, 4) };
    if packet.is_null() {
        note(512);
        return None;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(dx_packet(first, count, batch).as_ptr(), packet, words);
        ((buffer + 0x122d) as *mut u8).write(1);
    }
    Some(packet as usize)
}
fn vk_submit(buffer: usize, batch: bool, plan: &Plan) {
    // For one instance the game's indexed path duplicates the state setup
    // and dispatch of its batch path, except for the extra 0xd0 guard and
    // its firstIndex argument. Preserve that guard after native preparation.
    let prepare: unsafe extern "system" fn(usize) =
        unsafe { std::mem::transmute(at(profile::VK.prepare)) };
    let indexed: unsafe extern "system" fn(usize, u32, u32) =
        unsafe { std::mem::transmute(at(profile::VK.indexed)) };
    unsafe { prepare(buffer) };
    if (batch && unsafe { field::<u8>(buffer, 0xd0) } == 0)
        || unsafe { field::<u8>(buffer, 0x8f7) } == 0
    {
        note(512);
        return;
    }
    let split = plan.fragments.as_ref().is_some_and(|data| {
        let bind: unsafe extern "system" fn(usize, u8) =
            unsafe { std::mem::transmute(at(profile::VK_BIND)) };
        unsafe { bind(buffer, 1) };
        crate::geometry::draw_part(
            buffer,
            plan.identity.part.vertex,
            plan.identity.part.position,
            &data.bytes,
            data.count(),
            data.uv_offset,
        )
    });
    if split {
        CUT_HITS.fetch_add(1, Relaxed);
    }
    let spans = if split {
        plan.ranges.intact()
    } else {
        plan.ranges.ranges()
    };
    for r in spans {
        unsafe { indexed(buffer, r.first, r.count) }
    }
    recorded(plan, batch);
}
#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    #[test]
    fn unavailable_caller_forwards_all_native_draws_once_with_their_original_arguments() {
        use std::cell::RefCell;
        type Draw = (usize, usize, Option<u32>);
        thread_local! {
            static CALLS: RefCell<Vec<Draw>> = const { RefCell::new(Vec::new()) };
        }
        unsafe extern "system" fn single(model: usize, buffer: usize) {
            CALLS.with_borrow_mut(|v| v.push((model, buffer, None)));
        }
        unsafe extern "system" fn instances(model: usize, buffer: usize, n: u32) {
            CALLS.with_borrow_mut(|v| v.push((model, buffer, Some(n))));
        }
        for profile in [&profile::DX11, &profile::VK] {
            let resolve = |site| {
                if site == profile.draw {
                    single as *const () as usize
                } else {
                    assert_eq!(site, profile.instance_draw);
                    instances as *const () as usize
                }
            };
            for n in [None, Some(0), Some(1), Some(2), Some(u32::MAX)] {
                let model = (1usize << 53) + 1;
                let buffer = usize::MAX - 17;
                assert!(unsafe { ranges(profile, model, buffer, n, None, resolve) }.is_none());
                CALLS.with_borrow_mut(|v| {
                    assert_eq!(&**v, &[(model, buffer, n)]);
                    v.clear();
                });
            }
        }
    }

    #[test]
    fn one_instance_preserves_index_offsets() {
        assert_eq!(dx_packet(6, 12, true), [0x29, 0, 1, 6, 12, 0]);
        assert_eq!(&dx_packet(6, 12, false)[..4], &[0x28, 6, 12, 0]);
    }
    #[test]
    fn selected_draw_requires_object_and_live_buffers() {
        // Two independent renderables referring to the exact same model.
        let mut model = [0usize; 16];
        let mut objects = [[0usize; 20]; 2];
        let mut vertex = 0x50000usize;
        let index = 0x60000usize;
        let pointer = model.as_mut_ptr() as usize;
        let mut attributes = [[0u8, 1, 0, 0, 0, 3]];
        model[6] = 3 | (2 << 32);
        model[7] = 3 | (12 << 32);
        model[8] = attributes.as_mut_ptr() as usize;
        model[9] = 1 | (1 << 32);
        model[10] = (&raw mut vertex) as usize;
        model[11] = (&raw const index) as usize;
        model[12] = 1;
        objects[0][16] = pointer;
        objects[1][16] = pointer;
        let one = objects[0].as_ptr() as usize;
        let two = objects[1].as_ptr() as usize;
        let identity = Identity {
            lifetime: 1,
            part: DrawPart {
                object_slot: 0,
                attributes: Arc::from(attributes),
                vertices: 3,
                first: 0,
                stream: 0,
                stride: 12,
                width: 2,
                drawable: one,
                model: pointer,
                vertex,
                position: 0,
                index,
                count: 3,
            },
        };
        let surface = surface::Surface::build(&[[Vec3::ZERO, Vec3::X, Vec3::Y]], Vec3::Z).unwrap();
        let p = Vec3::new(0.2, 0.2, 0.1);
        let draws = surface
            .reject(
                &[[p, p + Vec3::X * 0.01, p + Vec3::Y * 0.01]],
                Mat4::IDENTITY,
                0.001,
            )
            .unwrap();
        let snapshot = Snapshot {
            published: Instant::now(),
            plans: vec![Plan {
                serial: next_serial(),
                identity,
                ranges: Arc::new(draws),
                fragments: None,
            }],
        };
        *PLANS.write().unwrap() = Some(snapshot);
        ACTIVE.store(true, Release);
        let mut ctx = [0x70000usize, 1 | (8 << 32)];
        let context = ctx.as_ptr() as usize;
        assert!(select(pointer, ctx[0], one, context).is_some());
        assert!(select(pointer, ctx[0], two, context).is_none());
        assert!(select(pointer, ctx[0] + 1, one, context).is_none());
        ctx[1] = 7;
        assert!(select(pointer, ctx[0], one, context).is_none());
        ctx[1] = 0x800 | (16 << 32);
        assert!(select(pointer, ctx[0], one, context).is_some());
        ctx[1] = 2 | (32 << 32);
        assert!(select(pointer, ctx[0], one, context).is_some());
        for (field, value) in [
            (6, 6 | (2 << 32)),
            (6, 3 | (4 << 32)),
            (7, 6 | (12 << 32)),
            (7, 3 | (16 << 32)),
            (9, 1),
            (12, 0),
        ] {
            let saved = std::mem::replace(&mut model[field], value);
            assert!(select(pointer, ctx[0], one, context).is_none());
            model[field] = saved;
        }
        attributes[0][5] = 6;
        assert!(select(pointer, ctx[0], one, context).is_none());
        attributes[0][5] = 3;
        assert!(select(pointer, ctx[0], one, context).is_some());
        std::hint::black_box(attributes);
        vertex += 1;
        assert!(select(pointer, ctx[0], one, context).is_none());
        reset();
        vertex -= 1;
        assert!(select(pointer, ctx[0], one, context).is_none());
        std::hint::black_box((model, vertex, objects));
    }
}
