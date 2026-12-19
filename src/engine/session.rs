//! Native client provider. GateKit owns the application slot and the active
//! system claims. Forwarding targets stay pinned even after retirement.

mod claims;
use super::{
    Id, Step, World, abi, at,
    ecs::{ClientObservation, ClientWorld, System},
    hooks, read, requests,
};
use crate::log;
use claims::{Directory, Identity, Slot};
use gatekit_sdk::bindings as host;
use std::{
    cell::Cell,
    mem::transmute,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
    },
};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Phase {
    Before,
    After,
}
type Handler = for<'phase> fn(World<'phase>, u64, Step, Phase, usize);
type StateHandler = fn(u64, u32, bool);
type AppUpdate = unsafe extern "system" fn(usize, usize);
type Update = unsafe extern "system" fn(usize, usize, usize);

struct Binding {
    step: Step,
    name: &'static str,
    handler: Handler,
    slot: Mutex<Slot>,
    original: AtomicUsize,
    noticed: AtomicBool,
    failed: AtomicBool,
}
impl Binding {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|error| error.into_inner())
    }
    fn dispatch(
        &self,
        index: usize,
        world_ptr: usize,
        instance: usize,
        phase: Phase,
        generation: u64,
    ) {
        if !enabled() || self.failed.load(Acquire) {
            return;
        }
        let Some(_scope) = Scope::enter(world_ptr, (phase == Phase::After).then_some(self.step))
        else {
            return;
        };
        let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if !enabled() || self.failed.load(Acquire) {
            return;
        }
        let Some(target) = self.slot().live else {
            return;
        };
        let Some(observation) = observed_world() else {
            return;
        };
        let world = observation.view();
        if world.ptr == 0
            || world.ptr != world_ptr
            || target.generation != generation
            || target.world != state.world
            || target.identity.instance != instance
            || target.apply(
                resolve(&world, target.identity.id),
                hook(index),
                host::VERIFY,
                |_| false,
            ) != host::OK
        {
            return;
        }
        let observed_phase = match phase {
            Phase::Before => 1,
            Phase::After => 2,
        };
        if catch_unwind(AssertUnwindSafe(|| {
            // The pre-update visibility queue is a borrowed observation.
            // All three shared storage families require a completed update.
            let fields = if phase == Phase::After {
                crate::host::enter(
                    key(index),
                    REVISION.load(Acquire),
                    observed_phase,
                    state.epoch,
                )
            } else {
                None
            };
            if fields.is_some() {
                FIELD_WORLD.set(Some(target.world));
            }
            (self.handler)(world, target.world, self.step, phase, instance);
            FIELD_WORLD.set(None);
        }))
        .is_err()
        {
            requests::clear();
            if !self.failed.swap(true, AcqRel) {
                log(format!("ECS disabled {} after callback panic", self.name));
            }
        } else {
            crate::host::notify(
                key(index),
                REVISION.load(Acquire),
                observed_phase,
                state.epoch,
            );
        }
    }
}
struct Session {
    original: AppUpdate,
    image: [u8; 32],
    app_slot: u32,
    bindings: Vec<Binding>,
}
struct State {
    listener: Option<StateHandler>,
    previous: Option<(usize, u32)>,
    directory: Option<Directory>,
    world: u64,
    epoch: u64,
    declined: u64,
}
static STATE: Mutex<State> = Mutex::new(State {
    listener: None,
    previous: None,
    directory: None,
    world: 0,
    epoch: 0,
    declined: 0,
});
static REGISTRATIONS: Mutex<Vec<Binding>> = Mutex::new(Vec::new());
static SESSION: OnceLock<Session> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
// Observers may be registered from READY or the owning ECS phase. No
// adapter borrows the callback STATE while GateKit changes the roster.
static CHANGES: Mutex<()> = Mutex::new(());
static REVISION: AtomicU64 = AtomicU64::new(1);
static WORLD: AtomicU64 = AtomicU64::new(0);

pub(super) fn enabled() -> bool {
    ENABLED.load(Acquire)
        && crate::host::active()
        && SESSION.get().is_some_and(|session| {
            // The main image stays mapped. GateKit verified the alignment and
            // bounds before enabling dispatch. A foreign successor can still
            // forward through our wrapper, but cannot retain its privileges.
            let entry = unsafe { &*(at(session.app_slot) as *const AtomicUsize) };
            entry.load(Acquire) == app_update as *const () as usize
        })
}
pub(super) fn transition(
    change: impl FnOnce(u64, &mut dyn FnMut(Option<u64>) -> bool) -> bool,
) -> bool {
    let Some(session) = SESSION.get() else {
        return false;
    };
    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    enabled()
        && change(WORLD.load(Acquire), &mut |skip| {
            session.publish(false, skip).is_some()
        })
}
thread_local! {
    static CALLBACK: Cell<Option<(usize, Option<Step>)>> = const { Cell::new(None) };
    static FIELD_WORLD: Cell<Option<u64>> = const { Cell::new(None) };
}

struct Scope;
impl Scope {
    // Native calls can re-enter another wrapped system. Forward the native
    // callback in this case without reborrowing the mod's mutable state.
    fn enter(owner: usize, completed: Option<Step>) -> Option<Self> {
        if CALLBACK.get().is_some() {
            return None;
        }
        CALLBACK.set(Some((owner, completed)));
        Some(Self)
    }

    fn permits(w: World, step: Step) -> bool {
        w.ptr != 0 && CALLBACK.get() == Some((w.ptr, Some(step)))
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        FIELD_WORLD.set(None);
        CALLBACK.set(None)
    }
}
pub(super) fn binding_world() -> Option<u64> {
    let world = WORLD.load(Acquire);
    FIELD_WORLD
        .get()
        .filter(|&id| id != 0 && id == world && enabled())
}

pub(super) fn owns_callback(w: World) -> bool {
    w.ptr != 0 && enabled() && CALLBACK.get().is_some_and(|(owner, _)| owner == w.ptr)
}

/// Reads can run after the declared system even without shared write privileges.
pub(super) fn completed(w: World, step: Step) -> bool {
    Scope::permits(w, step) && enabled()
}

unsafe extern "system" fn update<const N: usize>(instance: usize, owner: usize, time: usize) {
    let Some(b) = SESSION.get().and_then(|s| s.bindings.get(N)) else {
        return;
    };
    let original = b.original.load(Acquire);
    if original == 0 {
        return;
    }
    let native: Update = unsafe { transmute(original) };
    let generation = b.slot().live.map_or(0, |target| target.generation);
    let dispatch = |phase| {
        if catch_unwind(AssertUnwindSafe(|| {
            b.dispatch(N, owner, instance, phase, generation)
        }))
        .is_err()
        {
            b.failed.store(true, Release)
        }
    };
    dispatch(Phase::Before);
    unsafe { native(instance, owner, time) };
    dispatch(Phase::After);
}
const UPDATES: [Update; 16] = [
    update::<0>,
    update::<1>,
    update::<2>,
    update::<3>,
    update::<4>,
    update::<5>,
    update::<6>,
    update::<7>,
    update::<8>,
    update::<9>,
    update::<10>,
    update::<11>,
    update::<12>,
    update::<13>,
    update::<14>,
    update::<15>,
];

unsafe extern "system" fn app_update(app: usize, time: usize) {
    let stamp = enabled()
        .then(|| match catch_unwind(poll) {
            Ok(stamp) => stamp,
            Err(_) => {
                ENABLED.store(false, Release);
                if crate::host::active() {
                    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
                    let revision = REVISION.load(Acquire);
                    let _ = crate::host::replace_bindings(revision, &[]);
                }
                log("ECS disabled after inconsistent world registration");
                None
            }
        })
        .flatten();
    let observe = |phase| {
        if let Some((revision, epoch)) = stamp {
            crate::host::notify(APPLICATION, revision, phase, epoch);
        }
    };
    observe(1);
    if let Some(session) = SESSION.get() {
        unsafe { (session.original)(app, time) }
    }
    observe(2);
}
fn application(session: &Session, action: u32) -> i32 {
    let result = hooks::table(
        at(session.app_slot),
        session.original as usize,
        app_update as *const () as usize,
        action,
    );
    if action == host::VERIFY {
        ENABLED.store(result == host::OK, Release);
    } else if action == host::DETACH && result != host::REJECTED {
        ENABLED.store(false, Release);
    }
    result
}

fn observed_world() -> Option<ClientObservation> {
    let api = abi::api()?;
    unsafe {
        let slot = at(api.image.profile.client_slot);
        if !read(slot, 8) {
            return None;
        }
        let client = (slot as *const usize).read_unaligned();
        if client == 0 {
            return Some(ClientObservation::default());
        }
        let field = client.checked_add(0x1a8)?;
        if !read(field, 8) {
            return None;
        }
        let ptr = (field as *const usize).read_unaligned();
        if ptr != 0 && (!ptr.is_multiple_of(8) || !read(ptr, size_of::<ClientWorld>())) {
            return None;
        }
        Some(ClientObservation { ptr, client })
    }
}

pub fn watch(step: Step, name: &'static str, handler: Handler) -> bool {
    let mut registrations = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    if SESSION.get().is_some()
        || step as usize != registrations.len()
        || name.is_empty()
        || registrations.len() == UPDATES.len()
        || registrations.iter().any(|b| b.name == name)
    {
        return false;
    }
    registrations.push(Binding {
        step,
        name,
        handler,
        slot: Mutex::default(),
        original: AtomicUsize::new(0),
        noticed: AtomicBool::new(false),
        failed: AtomicBool::new(false),
    });
    true
}
pub fn on_state(listener: StateHandler) {
    if SESSION.get().is_none() {
        STATE.lock().unwrap_or_else(|e| e.into_inner()).listener = Some(listener)
    }
}

const APPLICATION: u64 = 1;
pub(super) const fn key(index: usize) -> u64 {
    2 + index as u64
}
fn hook(index: usize) -> usize {
    UPDATES[index] as usize
}

impl Session {
    fn publish(&self, pending: bool, skip: Option<u64>) -> Option<u64> {
        let mut claims = vec![self.application()];
        for (index, binding) in self.bindings.iter().enumerate() {
            let slot = binding.slot();
            if let Some(target) = if pending { slot.pending } else { slot.live } {
                claims.push(target.declaration(key(index), binding.name));
            }
        }
        hooks::append(self.image, skip, &mut claims);
        let next = crate::host::replace_bindings(REVISION.load(Acquire), &claims)?;
        if let Some(mask) = skip {
            hooks::retired(mask);
        }
        REVISION.store(next, Release);
        Some(next)
    }
    fn application(&self) -> host::Binding<'static> {
        host::Binding::module(
            APPLICATION,
            "client.application.update",
            self.image,
            self.app_slot,
            size_of::<AtomicUsize>() as u32,
            "application-update-x64-v1",
            adapter,
        )
    }
}

fn directory(world: World, native: &ClientWorld) -> Directory {
    Directory {
        client: world.client,
        world: world.ptr,
        data: native.systems.data as usize,
    }
}

fn resolve<'a>(world: &'a World<'_>, id: Id) -> Option<(Identity, &'a AtomicUsize)> {
    let native = world.native()?;
    let system = native.system(id)?;
    let identity = Identity {
        directory: directory(*world, native),
        id,
        instance: system.instance,
    };
    Some((identity, &system.update))
}

unsafe extern "C" fn adapter(key: u64, generation: u64, action: u32) -> i32 {
    catch_unwind(|| change(key, generation, action)).unwrap_or(host::UNCERTAIN)
}

fn change(key: u64, generation: u64, action: u32) -> i32 {
    let Some(session) = SESSION.get() else {
        return host::REJECTED;
    };
    if key == APPLICATION && generation == 0 {
        return application(session, action);
    }
    let Some(index) = key.checked_sub(2).map(|id| id as usize) else {
        return host::REJECTED;
    };
    let Some(binding) = session.bindings.get(index) else {
        return host::REJECTED;
    };
    let Some(target) = binding.slot().resolve(generation) else {
        return host::REJECTED;
    };
    let Some(observation) = observed_world() else {
        return host::UNCERTAIN;
    };
    let world = observation.view();
    let id = target.identity.id;
    if let Some(native) = world.native()
        && directory(world, native) == target.identity.directory
        && u32::from(id) < native.systems.count
        && !read(
            native.systems.data.wrapping_add(id as usize) as usize,
            size_of::<System>(),
        )
    {
        return host::UNCERTAIN;
    }
    let current = resolve(&world, id);
    let result = target.apply(current, hook(index), action, |slot| {
        super::memory::writable(std::ptr::from_ref(slot) as usize, size_of::<AtomicUsize>())
    });
    if result == host::OK && action == host::VERIFY {
        binding.noticed.store(false, Release);
    }
    result
}

/// The host checks all staged declarations after successful initialization.
/// No engine callback is installed by watch or initialize.
pub fn initialize() -> bool {
    let mut pending = REGISTRATIONS.lock().unwrap_or_else(|e| e.into_inner());
    if SESSION.get().is_some() {
        return false;
    }
    let Some(api) = abi::api() else { return false };
    if api.thread_index == 0 || api.remove_component == 0 || api.create_mask == 0 {
        log("ECS equipment masking unavailable")
    }
    if api.create_fade.contains(&0) {
        log("One or more camera fade bindings are unavailable")
    }
    let mut image = [0; 32];
    if api.image.digest.len() != 64 {
        return false;
    }
    for (out, hex) in image
        .iter_mut()
        .zip(api.image.digest.as_bytes().as_chunks::<2>().0)
    {
        let Some(byte) = std::str::from_utf8(hex)
            .ok()
            .and_then(|s| u8::from_str_radix(s, 16).ok())
        else {
            return false;
        };
        *out = byte;
    }
    let original = at(api.image.profile.update_proc);
    if !api.code.contains(&original) {
        return false;
    }
    let session = Session {
        original: unsafe { transmute::<usize, AppUpdate>(original) },
        image,
        app_slot: api.image.profile.update_slot,
        bindings: std::mem::take(&mut *pending),
    };
    let application = session.application();
    if SESSION.set(session).is_err() || crate::host::replace_bindings(0, &[application]) != Some(1)
    {
        log("ECS application observation rejected by GateKit");
        return false;
    }
    true
}

pub(super) fn playing(id: u32) -> bool {
    matches!(id, 16 | 18 | 21)
}

fn poll() -> Option<(u64, u64)> {
    let _scope = Scope::enter(0, None)?;
    let session = SESSION.get()?;
    let api = abi::api()?;
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let observation = observed_world()?;
    let world = observation.view();
    let native = world.native();
    let id = if native.is_some() { world.state() } else { 0 };
    let playing = playing(id);
    let active = native
        .filter(|n| playing && n.ready())
        .map(|n| directory(world, n));
    let changed_world = state.directory != active;
    if changed_world {
        state.world = state
            .world
            .checked_add(1)
            .expect("Client generation exhausted");
        state.directory = active;
        WORLD.store(if active.is_some() { state.world } else { 0 }, Release);
    }
    state.epoch = state
        .epoch
        .checked_add(1)
        .expect("Application epoch exhausted");
    let previous = native.map(|_| (world.ptr, id));
    if state.previous != previous || changed_world {
        if changed_world || !playing {
            requests::clear()
        }
        let replaced = state.previous.is_some_and(|(ptr, _)| ptr != world.ptr);
        state.previous = previous;
        if let Some(native) = native {
            log(format!(
                "ECS state={id} active={} systems={} types={}",
                native.active, native.systems.count, native.type_count
            ));
        }
        if let Some(listener) = state.listener
            && catch_unwind(|| listener(WORLD.load(Acquire), id, replaced)).is_err()
        {
            state.listener = None;
            log("ECS disabled state listener after callback panic");
        }
    }
    let mut changed = false;
    for (index, binding) in session.bindings.iter().enumerate() {
        let mut slot = binding.slot();
        let mut installed = false;
        let desired = active.and_then(|_| {
            if binding.failed.load(Acquire) {
                return None;
            }
            let id = world.system_id(binding.name);
            let (identity, entry) = resolve(&world, id)?;
            if identity.instance == 0 {
                return None;
            }
            let proc = entry.load(Acquire);
            if proc == 0 {
                return None;
            }
            let original = binding.original.load(Acquire);
            if proc == hook(index) {
                let target = slot
                    .live
                    .filter(|t| t.identity == identity && t.world == state.world)?;
                installed = true;
                return Some((identity, state.world, target.original));
            }
            // A retained forwarding wrapper must always call the same
            // engine target, even if a foreign chain outlives this world.
            if !api.code.contains(&proc) || (original != 0 && original != proc) {
                if !binding.noticed.swap(true, AcqRel) {
                    log(format!(
                        "ECS unrelated callback retained [{id}] {}",
                        binding.name
                    ));
                }
                return None;
            }
            binding.original.store(proc, Release);
            Some((identity, state.world, proc))
        });
        changed |= slot.prepare(desired, installed);
    }
    // Keep old and proposed identities available until GateKit confirms
    // the full set, including rollback of any partial failure.
    let _guard = CHANGES.lock().unwrap_or_else(|e| e.into_inner());
    let revoked = hooks::revoked(WORLD.load(Acquire));
    if !changed && (revoked == 0 || revoked == state.declined) {
        return Some((REVISION.load(Acquire), state.epoch));
    }
    let Some(next) = session.publish(changed, (revoked != 0).then_some(revoked)) else {
        state.declined = revoked;
        log("ECS binding transition declined");
        return None;
    };
    state.declined = 0;
    if !changed {
        return Some((next, state.epoch));
    }
    for binding in &session.bindings {
        let mut slot = binding.slot();
        if slot.pending != slot.live
            && let Some(target) = slot.pending
        {
            log(format!(
                "ECS watching [{}] {} generation={}",
                target.identity.id, binding.name, target.generation
            ));
        }
        slot.commit();
    }
    Some((next, state.epoch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_reads_require_the_matching_world_step_and_thread_without_a_write_lease() {
        let sample = ClientObservation { ptr: 7, client: 0 };
        let w = sample.view();
        {
            let _guard = Scope::enter(w.ptr, Some(Step::Equipment)).unwrap();
            assert!(Scope::permits(w, Step::Equipment));
            assert!(FIELD_WORLD.get().is_none());
            assert!(!Scope::permits(w, Step::Visual));
            assert!(!Scope::permits(
                ClientObservation { ptr: 8, client: 0 }.view(),
                Step::Equipment
            ));
            std::thread::spawn(|| {
                assert!(!Scope::permits(
                    ClientObservation { ptr: 7, client: 0 }.view(),
                    Step::Equipment
                ))
            })
            .join()
            .unwrap();
        }
        assert!(!Scope::permits(w, Step::Equipment));
        let _next = Scope::enter(w.ptr, None).unwrap();
        assert!(!Scope::permits(w, Step::Equipment));
    }

    #[test]
    fn a_live_world_is_neither_send_nor_sync() {
        // Either extra implementation would make the type argument ambiguous.
        trait Local<T> {
            fn check() {}
        }
        impl<T> Local<()> for T {}
        impl<T: Send> Local<u8> for T {}
        impl<T: Sync> Local<u16> for T {}
        <World<'_> as Local<_>>::check();
    }

    #[test]
    fn a_panicking_callback_cannot_leave_a_phase_for_the_next_dispatch() {
        let mut nested_denied = false;
        let aborted = catch_unwind(AssertUnwindSafe(|| {
            let _guard = Scope::enter(7, Some(Step::Equipment)).unwrap();
            FIELD_WORLD.set(Some(11));
            nested_denied = Scope::enter(8, Some(Step::Visual)).is_none();
            panic!("aborted provider");
        }));
        assert!(aborted.is_err());
        assert!(nested_denied);
        assert!(CALLBACK.get().is_none());
        assert!(FIELD_WORLD.get().is_none());
        let _next = Scope::enter(7, None).unwrap();
        assert!(FIELD_WORLD.get().is_none());
    }
}
