//! Isolated client-side TLPreviewDummy instances. Never add an entity to an
//! inventory or destroy an entity merely because it has the same template.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::engine::{
    belt::{Registration, StartError},
    ecs::{ComponentState, Issuance},
    memory::try_field,
    *,
};
use glam::Vec3;
use std::{
    collections::HashMap,
    mem::{size_of, transmute},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
};

#[derive(Clone, Copy)]
struct Instance {
    allocation: u64,
    world: usize,
    token: usize,
    scene: usize,
    attached: bool,
    observed: bool,
    issue: Issuance,
    owner: Owner,
}
impl Instance {
    // Construction and publication can straddle several ECS batches. Loss
    // of an already published token is different from the first absence.
    fn presence(
        &mut self,
        world: usize,
        owner: Owner,
        actual: Option<ComponentState>,
    ) -> Option<bool> {
        if self.world != world || self.owner != owner {
            return Some(false);
        }
        match actual? {
            ComponentState::Absent if !self.observed => None,
            ComponentState::Present(token) if token == self.token => {
                self.observed = true;
                Some(true)
            }
            _ => Some(false),
        }
    }

    fn same(self, other: Self) -> bool {
        self.allocation == other.allocation
            && self.token == other.token
            && self.world == other.world
            && self.owner == other.owner
            && self.scene == other.scene
    }
}
static NEXT_ALLOCATION: AtomicU64 = AtomicU64::new(1);
static OWNED: LazyLock<Mutex<HashMap<Handle, Instance>>> = LazyLock::new(Default::default);
fn registry() -> std::sync::MutexGuard<'static, HashMap<Handle, Instance>> {
    OWNED.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn owned(h: Handle) -> bool {
    registry().contains_key(&h)
}
pub fn reset() {
    registry().clear()
}

#[repr(C)]
struct Callback {
    block: usize,
    operations: [usize; 3],
    captures: [u64; 4],
    state: u32,
    event: usize,
    refs: AtomicI32,
}
const _: () = assert!(size_of::<Callback>() == 0x58);
extern "system" fn ready() {}
unsafe extern "system" fn transfer(_: usize, from: *const usize, to: *mut usize) -> *mut usize {
    if !to.is_null() && !from.is_null() {
        std::ptr::copy(from, to, 3);
    }
    to
}

/// The TEB belongs to this thread for its lifetime. A DLL load can move
/// the static TLS vector, so only the TEB address may be cached.
fn current_teb() -> Option<usize> {
    use windows_sys::Win32::{
        Foundation::{HANDLE, NTSTATUS},
        System::{
            Kernel::NT_TIB,
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::{GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId},
        },
    };

    #[derive(Default)]
    #[repr(C)]
    struct ThreadBasicInformation {
        exit_status: NTSTATUS,
        teb: usize,
        process: usize,
        thread: usize,
        affinity: usize,
        priority: i32,
        base_priority: i32,
    }
    const _: () = assert!(size_of::<ThreadBasicInformation>() == 48);
    type Query =
        unsafe extern "system" fn(HANDLE, i32, *mut std::ffi::c_void, u32, *mut u32) -> NTSTATUS;
    // Query the current thread only. Reject a missing export or a response
    // that does not match the Windows x64 ThreadBasicInformation layout.
    unsafe {
        let module = GetModuleHandleW(windows_sys::w!("ntdll.dll"));
        if module.is_null() {
            return None;
        }
        let query: Query = transmute(GetProcAddress(
            module,
            c"NtQueryInformationThread".as_ptr().cast(),
        )?);
        let mut info = ThreadBasicInformation::default();
        let size = size_of::<ThreadBasicInformation>() as u32;
        let mut written = 0;
        if query(
            GetCurrentThread(),
            0,
            (&raw mut info).cast(),
            size,
            &mut written,
        ) != 0
            || written != size
            || info.process != GetCurrentProcessId() as usize
            || info.thread != GetCurrentThreadId() as usize
            || try_field::<usize>(info.teb, std::mem::offset_of!(NT_TIB, Self_))? != info.teb
        {
            return None;
        }
        Some(info.teb)
    }
}

fn executable_tls() -> Option<usize> {
    thread_local! {
        static TEB: Option<usize> = current_teb();
    }
    let teb = TEB.with(|address| *address)?;
    // The supported x64 images use static TLS module zero. TlsGetValue
    // addresses the independent dynamic slots allocated by TlsAlloc.
    unsafe {
        let slots = try_field::<usize>(teb, 0x58)?;
        try_field::<usize>(slots, 0).filter(|&tls| tls != 0)
    }
}

/// The game uses two template banks. Read the active index on each lookup.
fn active_bank() -> Option<(usize, u32)> {
    unsafe {
        let manager = field::<usize>(at(build().templates), 0);
        if manager == 0 {
            return None;
        }
        template_bank(manager, executable_tls()?)
    }
}

unsafe fn template_bank(manager: usize, tls: usize) -> Option<(usize, u32)> {
    unsafe {
        let index = try_field::<u8>(tls, 8)? as usize;
        if index > 1 {
            return None;
        }
        let bank = field::<usize>(manager, 0x20 + 8 * index);
        if bank == 0 {
            return None;
        }
        let size = field::<u32>(bank, 8);
        let buckets = field::<usize>(bank, 16);
        if size == 0 || size > 4_000_000 || buckets == 0 || field::<u32>(bank, 24) == 0 {
            return None;
        }
        Some((buckets, size))
    }
}
pub(in crate::engine) fn item_template(name: Name) -> usize {
    if name.id == u32::MAX {
        return 0;
    }
    unsafe {
        let Some((buckets, size)) = active_bank() else {
            return 0;
        };
        let mut node = field::<usize>(buckets, 8 * (name.id % size) as usize);
        for _ in 0..1024 {
            if node == 0 {
                break;
            }
            if field::<Name>(node, 8).id == name.id {
                let t = field::<usize>(node, 16);
                if t != 0 && field::<Name>(t, 0x10).id == name.id {
                    return checked_item(t);
                }
            }
            node = field::<usize>(node, 0);
        }
        0
    }
}
fn checked_item(t: usize) -> usize {
    unsafe {
        let methods = field::<usize>(t, 0);
        if methods == 0 {
            return 0;
        }
        let method = field::<usize>(methods, 24);
        if method == 0 {
            return 0;
        }
        let get: unsafe extern "system" fn(usize) -> *const Name = transmute(method);
        if get(t).as_ref().is_some_and(|n| n.text() == "item") {
            t
        } else {
            0
        }
    }
}

// Unique equipment can have a client CacheTemplate without a root in
// the global bank. Borrow the live item's template for this callback only.
// The two managers and the cache tag are part of the verified VisualSystem
// layout. Never keep the cache locked while invoking the dummy loader.
fn cached_item(w: World, name: Name) -> usize {
    use windows_sys::Win32::System::Threading::{ReleaseSRWLockShared, TryAcquireSRWLockShared};
    let system = w.system(w.system_id("ecl::VisualSystem"));
    unsafe {
        if !read(system, 0x2c0)
            || field::<usize>(system, 0x2b8) != field::<usize>(at(build().templates), 0)
        {
            return 0;
        }
        let cache = field::<usize>(system, 0x2a8);
        if !read(cache, 0xd8) || field::<u8>(cache, 8) != 3 || !writable(cache + 0xd0, 8) {
            return 0;
        }
        let lock = (cache + 0xd0) as *mut _;
        if !TryAcquireSRWLockShared(lock) {
            return 0;
        }
        let map = field::<Table<Name, usize>>(cache, 0x10);
        let template = map.find(name).as_ref().copied().unwrap_or(0);
        ReleaseSRWLockShared(lock);
        if !read(template, 0x20)
            || field::<Name>(template, 0x10) != name
            || field::<u32>(template, 0x1c) >> 29 != 3
        {
            return 0;
        }
        checked_item(template)
    }
}

pub(in crate::engine) fn spawn_belt(
    w: World,
    name: Name,
    scene: usize,
    registration: Registration,
) -> Result<Handle, StartError> {
    spawn(w, name, scene, Owner::Belt(registration))
}

/// Register ownership before invoking setup. The ECS component may
/// become observable later than allocation of the client dummy.
fn spawn(w: World, name: Name, scene: usize, owner: Owner) -> Result<Handle, StartError> {
    unsafe {
        if scene == 0 || w.ptr == 0 {
            return Err(StartError::Rejected);
        }
        let image = build();
        let resources = field::<usize>(at(image.resources), 0);
        let mut template = item_template(name);
        if template == 0 && name.id != u32::MAX {
            template = cached_item(w, name);
        }
        if resources == 0 || template == 0 {
            return Err(StartError::AwaitingInputs);
        }
        let mut id = [0u8; 16];
        if BCryptGenRandom(
            std::ptr::null_mut(),
            id.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        ) < 0
        {
            return Err(StartError::Rejected);
        }
        id[7] = (id[7] & 15) | 64;
        id[9] = (id[9] & 63) | 128;
        let alloc = Allocator::new();
        let memory = alloc.allocate(size_of::<Callback>());
        if memory == 0 {
            return Err(StartError::Rejected);
        }
        let make: unsafe extern "system" fn(*const u8, u8) -> usize =
            transmute(at(image.make_dummy));
        let setup: unsafe extern "system" fn(*const Handle, u32, usize, u8) =
            transmute(at(image.setup_dummy));
        let prepare: unsafe extern "system" fn(*mut usize, usize, usize, usize, usize) =
            transmute(at(image.prepare_dummy));
        let load: unsafe extern "system" fn(*mut usize, usize, *mut usize) =
            transmute(at(image.load_dummy));
        let token = make(id.as_ptr(), 1);
        let h = if token != 0 {
            field::<Handle>(token, 0x30)
        } else {
            0
        };
        if !valid(h) {
            alloc.release(memory);
            return Err(StartError::Unconfirmed);
        }
        let issue = Issuance::capture(w, h);
        registry().insert(
            h,
            Instance {
                allocation: match owner {
                    Owner::Private(allocation) => allocation,
                    _ => NEXT_ALLOCATION.fetch_add(1, Ordering::Relaxed),
                },
                world: w.ptr,
                token,
                scene,
                attached: false,
                observed: false,
                issue,
                owner,
            },
        );
        setup(&h, 0x1005, 0, 1);
        let mut world = w.ptr;
        prepare(&mut world, resources, scene, token, template);
        let cb = memory as *mut Callback;
        cb.write(Callback {
            block: memory + 8,
            operations: [
                ready as *const () as usize,
                transfer as *const () as usize,
                transfer as *const () as usize,
            ],
            captures: [0; 4],
            state: 0,
            event: 0,
            refs: AtomicI32::new(1),
        });
        let mut delegate = memory;
        load(&mut world, token, &mut delegate);
        // Loader has its own retained reference on asynchronous completion.
        if (*cb).refs.fetch_sub(1, Ordering::AcqRel) == 1 {
            if (*cb).event != 0 {
                CloseHandle((*cb).event as _);
            }
            alloc.release(memory);
        }
        Ok(h)
    }
}
fn present(w: World, h: Handle, owner: Owner) -> Option<bool> {
    let ty = w.ty("ecl::TLPreviewDummy");
    let mut owned = registry();
    let Some(instance) = owned.get_mut(&h) else {
        return Some(false);
    };
    if instance.world != w.ptr || instance.owner != owner {
        return Some(false);
    }
    let actual = instance.issue.read(w, h, ty);
    instance.presence(w.ptr, owner, actual)
}

pub(in crate::engine) fn belt_present(
    w: World,
    h: Handle,
    registration: Registration,
) -> Option<bool> {
    present(w, h, Owner::Belt(registration))
}

/// Equality proves the same registration and child. Keys are opaque even
/// inside the fade provider. Resolve native components afresh on every use.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::engine) struct FadeTarget {
    allocation: u64,
    child: actor::Part,
}
impl FadeTarget {
    pub(in crate::engine) fn registered(self, h: Handle) -> bool {
        registry()
            .get(&h)
            .is_some_and(|i| i.allocation == self.allocation)
    }
    pub(in crate::engine) fn shares_scene(self, source: &Visual) -> bool {
        source.index >= 0 && self.child.scene == source.scene
    }
    #[cfg(test)]
    pub(in crate::engine) fn fixture(
        allocation: u64,
        model: usize,
        resource: usize,
        rig: usize,
        scene: usize,
    ) -> Self {
        Self {
            allocation,
            child: actor::Part {
                model,
                resource,
                rig,
                scene,
                ..Default::default()
            },
        }
    }
}

pub(in crate::engine) fn fade_target(w: World, h: Handle) -> Option<FadeTarget> {
    let instance = registry().get(&h).copied()?;
    if instance.world != w.ptr
        || instance.scene == 0
        || w.get(h, w.ty("ecl::TLPreviewDummy")) != instance.token
    {
        return None;
    }
    let v = w.displayed(h)?;
    (v.scene == instance.scene).then_some(FadeTarget {
        allocation: instance.allocation,
        child: actor::Part::new(h, v),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::engine) enum Release {
    Pending,
    Submitted,
    Gone,
    Replaced,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Belt(Registration),
    Private(u64),
}

/// A separate allocation identity is necessary even if the game recycles
/// the entity handle before the previous release is observed.
#[derive(PartialEq, Eq, Hash)]
pub(in crate::engine) struct Private {
    pub handle: Handle,
    pub allocation: u64,
}
impl Private {
    pub fn spawn(w: World, name: Name, scene: usize) -> Option<Self> {
        let allocation = NEXT_ALLOCATION.fetch_add(1, Ordering::Relaxed);
        let owner = Owner::Private(allocation);
        let handle = spawn(w, name, scene, owner).ok()?;
        let instance = registry().get(&handle).copied()?;
        (instance.world == w.ptr && instance.scene == scene && instance.owner == owner)
            .then_some(Self { handle, allocation })
    }
    /// An absent component is inconclusive until its first publication.
    pub fn present(&self, w: World) -> Option<bool> {
        present(w, self.handle, Owner::Private(self.allocation))
    }
    pub fn retire(&self, w: World, submitted: bool) -> Release {
        retire(w, self.handle, Owner::Private(self.allocation), submitted)
    }
}

/// Observe withdrawal independently of the actor. It can leave the view
/// before the client publishes the new dummy or confirms its destruction.
#[derive(Default)]
pub(in crate::engine) struct Retirements {
    world: u64,
    pending: Vec<Pending>,
}
struct Pending {
    copy: Private,
    submitted: bool,
}
impl Pending {
    fn outstanding(&mut self, w: World) -> bool {
        match self.copy.retire(w, self.submitted) {
            Release::Pending => true,
            Release::Submitted => {
                self.submitted = true;
                true
            }
            Release::Replaced | Release::Gone => false,
        }
    }
}
impl Retirements {
    pub fn collect(&mut self, w: World, world: u64) {
        if self.world != world {
            self.pending.clear();
            self.world = world;
        }
        self.pending.retain_mut(|p| p.outstanding(w));
    }
    pub fn release(&mut self, w: World, world: u64, copy: Private) {
        if self.world != world {
            return;
        }
        let mut p = Pending {
            copy,
            submitted: false,
        };
        if p.outstanding(w) {
            self.pending.push(p)
        }
    }
}

pub(in crate::engine) fn retire_belt(
    w: World,
    h: Handle,
    registration: Registration,
    submitted: bool,
) -> Release {
    retire(w, h, Owner::Belt(registration), submitted)
}
fn retire(w: World, h: Handle, owner: Owner, submitted: bool) -> Release {
    let ty = w.ty("ecl::TLPreviewDummy");
    let mut owned = registry();
    let actual = owned
        .get_mut(&h)
        .filter(|i| i.world == w.ptr && i.owner == owner)
        .and_then(|i| i.issue.read(w, h, ty));
    let status = release_plan(&mut owned, w.ptr, h, owner, submitted, actual);
    drop(owned);
    // Destruction can reenter the client. Drop the registry lock first.
    if status == Release::Submitted {
        destroy_dummy(w, h);
    }
    #[cfg(feature = "fx-trace")]
    if let Owner::Private(allocation) = owner
        && status != Release::Pending
    {
        let state = match actual {
            Some(ComponentState::Expired) => "expired",
            Some(ComponentState::Absent) => "absent",
            Some(ComponentState::Present(_)) => "present",
            None => "unknown",
        };
        crate::log(format!(
            "Private prop={h:x} allocation={allocation} release={status:?} component={state}"
        ));
    }
    status
}

fn release_plan(
    owned: &mut HashMap<Handle, Instance>,
    world: usize,
    h: Handle,
    owner: Owner,
    submitted: bool,
    actual: Option<ComponentState>,
) -> Release {
    let Some(i) = owned.get(&h) else {
        return Release::Replaced;
    };
    if i.world != world || i.owner != owner {
        return Release::Replaced;
    }
    let status = match actual {
        None => return Release::Pending,
        Some(ComponentState::Absent) if !submitted && !i.observed => return Release::Pending,
        Some(ComponentState::Expired | ComponentState::Absent) => Release::Gone,
        Some(ComponentState::Present(token)) if token != i.token => Release::Replaced,
        Some(_) if submitted => return Release::Pending,
        Some(_) => return Release::Submitted,
    };
    owned.remove(&h);
    status
}

fn current(w: World, h: Handle, scene: usize) -> Option<Instance> {
    let i = registry().get(&h).copied()?;
    (i.world == w.ptr
        && i.scene == scene
        && scene != 0
        && w.get(h, w.ty("ecl::TLPreviewDummy")) == i.token)
        .then_some(i)
}
pub(in crate::engine) fn prepare(w: World, h: Handle, scene: usize, p: Vec3) -> bool {
    let Some(i) = current(w, h, scene) else {
        return false;
    };
    if i.attached || !p.is_finite() {
        return false;
    }
    unsafe {
        let ptr = visual(w, h);
        let Some(v) = ptr.as_ref() else { return false };
        if v.methods.is_null() || v.index >= 0 || !v.in_scene_or_loading(scene) {
            return false;
        }
        if v.transform.position != p {
            let set: unsafe extern "system" fn(*mut Visual, *const Vec3) =
                transmute(*v.methods.add(2));
            set(ptr, &p);
        }
    }
    true
}
pub(in crate::engine) fn place(w: World, h: Handle, scene: usize, t: Transform) -> bool {
    let Some(i) = current(w, h, scene) else {
        return false;
    };
    if !t.position.is_finite()
        || !t.scale.is_finite()
        || t.scale.min_element() <= 0.
        || t.scale.max_element() > 20.
        || !t.q.is_finite()
        || (t.q.length_squared() - 1.).abs() > 0.01
    {
        return false;
    }
    unsafe {
        let ptr = visual(w, h);
        let Some(v) = ptr.as_ref() else { return false };
        if v.methods.is_null() || !v.in_scene_or_loading(scene) {
            return false;
        }
        let resource = v.resource;
        if v.transform.position != t.position
            || v.transform.scale != t.scale
            || v.transform.q != t.q
        {
            let set: unsafe extern "system" fn(*mut Visual, *const Transform) =
                transmute(*v.methods.add(5));
            set(ptr, &t);
        }
        if !i.attached {
            // A transform callback may have retired or replaced the dummy.
            if current(w, h, scene).is_none_or(|x| !x.same(i) || x.attached)
                || w.displayed(h).is_none_or(|child| {
                    child.key() != ptr as usize
                        || child.resource != resource
                        || !child.in_scene_or_loading(scene)
                })
            {
                return false;
            }
            let attach: unsafe extern "system" fn(*mut usize, usize, usize) =
                transmute(at(build().add_to_scene));
            let mut world = w.ptr;
            attach(&mut world, i.token, scene);
            if let Some(x) = registry().get_mut(&h)
                && x.same(i)
            {
                x.attached = true
            }
        }
        w.displayed(h).is_some_and(|v| {
            v.key() == ptr as usize && v.resource == resource && v.scene == scene && v.index >= 0
        })
    }
}
fn destroy_dummy(w: World, h: Handle) {
    unsafe {
        let release: unsafe extern "system" fn(*mut usize, Handle) =
            transmute(at(build().destroy_dummy));
        let mut world = w.ptr;
        release(&mut world, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ComponentState::*;

    #[test]
    fn executable_tls_tracks_two_live_threads_independently() {
        use std::{cell::Cell, sync::Barrier, thread};
        thread_local! {
            static MARKER: Cell<u8> = const { Cell::new(0) };
        }
        let ready = Barrier::new(2);
        let sample = |value| {
            MARKER.set(value);
            let base = executable_tls();
            let marker = MARKER.with(|cell| cell.as_ptr() as usize);
            ready.wait();
            let base = base.expect("executable static TLS block");
            let offset = marker.checked_sub(base).expect("marker in executable TLS");
            assert_eq!(executable_tls(), Some(base));
            assert_eq!(unsafe { try_field::<u8>(base, offset) }, Some(value));
            (base, offset)
        };
        thread::scope(|scope| {
            let other = scope.spawn(|| sample(17));
            let first = sample(42);
            let second = other.join().unwrap();
            assert_ne!(first.0, second.0);
            assert_eq!(first.1, second.1);
        });
    }

    #[test]
    fn unavailable_or_invalid_index_cannot_select_either_bank() {
        let first = [0usize, 20, 0x4000, 1];
        let second = [0usize, 40, 0x8000, 1];
        let manager = [
            0usize,
            0,
            0,
            0,
            first.as_ptr() as usize,
            second.as_ptr() as usize,
        ];
        let lookup = |tls| unsafe { template_bank(manager.as_ptr() as usize, tls) };
        let mut tls = [0u8; 9];
        assert_eq!(lookup(tls.as_ptr() as usize), Some((0x4000, 20)));
        tls[8] = 1;
        assert_eq!(lookup(tls.as_ptr() as usize), Some((0x8000, 40)));
        tls[8] = 2;
        assert_eq!(lookup(tls.as_ptr() as usize), None);
        assert_eq!(lookup(0), None);
        assert_eq!(lookup(usize::MAX), None);
    }

    #[test]
    fn a_slow_loader_cannot_expire_a_valid_registration_or_resurrect_a_replacement() {
        for owner in [Owner::Belt(Registration::default()), Owner::Private(42)] {
            let mut instance = Instance {
                allocation: 42,
                world: 12,
                token: 3,
                scene: 5,
                attached: false,
                observed: false,
                issue: Issuance::default(),
                owner,
            };
            for _ in 0..1800 {
                assert_eq!(instance.presence(12, owner, Some(Absent)), None);
            }
            assert_eq!(instance.presence(12, owner, Some(Present(3))), Some(true));
            assert!(instance.observed);
            assert_eq!(instance.presence(12, owner, None), None);
            assert_eq!(instance.presence(12, owner, Some(Present(3))), Some(true));
            assert_eq!(instance.presence(12, owner, Some(Absent)), Some(false));
            assert_eq!(instance.presence(12, owner, Some(Expired)), Some(false));
            assert_eq!(instance.presence(12, owner, Some(Present(4))), Some(false));
            assert_eq!(instance.presence(13, owner, None), Some(false));
            assert_eq!(instance.presence(12, Owner::Private(43), None), Some(false));
        }
    }

    #[test]
    fn a_rebuilt_rig_ends_the_old_per_camera_claim() {
        let target = FadeTarget::fixture(1, 2, 3, 4, 5);
        let mut next = target;
        next.child.skeleton += 1;
        assert!(next != target);
        next = target;
        next.child.bones += 16;
        assert!(next != target);
        next = target;
        next.child.count += 1;
        assert!(next != target);
    }

    #[test]
    fn two_shows_across_withdrawal_do_not_resubmit_or_inherit_a_recycled_model() {
        let mut owned = HashMap::new();
        for allocation in [21, 22] {
            let owner = Owner::Private(allocation);
            let instance = Instance {
                allocation,
                world: 1,
                token: 7,
                scene: 4,
                attached: true,
                observed: false,
                issue: Issuance::default(),
                owner,
            };
            assert!(owned.insert(5, instance).is_none());
            assert_eq!(
                owned
                    .get_mut(&5)
                    .unwrap()
                    .presence(1, owner, Some(Present(7))),
                Some(true)
            );
            let poll =
                |map: &mut _, submitted, actual| release_plan(map, 1, 5, owner, submitted, actual);
            if allocation == 22 {
                assert_eq!(
                    release_plan(&mut owned, 1, 5, Owner::Private(21), true, Some(Expired)),
                    Release::Replaced
                );
                assert_eq!(owned[&5].allocation, 22);
            }
            assert_eq!(
                poll(&mut owned, false, Some(Present(7))),
                Release::Submitted
            );
            assert_eq!(poll(&mut owned, true, None), Release::Pending);
            assert_eq!(poll(&mut owned, true, Some(Present(7))), Release::Pending);
            assert_eq!(poll(&mut owned, true, Some(Expired)), Release::Gone);
            assert!(owned.is_empty());
        }
    }

    #[test]
    fn stale_private_release_cannot_remove_a_recycled_dummy() {
        let instance = Instance {
            allocation: 2,
            world: 1,
            token: 3,
            scene: 4,
            attached: true,
            observed: true,
            issue: Issuance::default(),
            owner: Owner::Private(2),
        };
        assert!(!instance.same(Instance {
            allocation: 3,
            ..instance
        }));
        assert!(!instance.same(Instance {
            token: 4,
            ..instance
        }));
        assert!(!instance.same(Instance {
            scene: 5,
            ..instance
        }));
        assert!(!instance.same(Instance {
            world: 2,
            ..instance
        }));
        let mut owned = HashMap::from([(5, instance)]);
        let retire = |owned: &mut _, allocation, status| {
            release_plan(owned, 1, 5, Owner::Private(allocation), false, Some(status))
        };
        assert_eq!(retire(&mut owned, 1, Present(3)), Release::Replaced);
        assert_eq!(owned[&5].allocation, 2);
        assert_eq!(retire(&mut owned, 2, Present(8)), Release::Replaced);
        assert!(owned.is_empty());
        owned.insert(
            5,
            Instance {
                observed: false,
                ..instance
            },
        );
        assert_eq!(retire(&mut owned, 2, Absent), Release::Pending);
        assert_eq!(retire(&mut owned, 2, Present(3)), Release::Submitted);
        assert_eq!(
            release_plan(&mut owned, 1, 5, Owner::Private(2), true, Some(Absent)),
            Release::Gone
        );
    }
    #[test]
    fn retirement_requires_readback_and_never_removes_another_registration() {
        let registration = Registration::default();
        let dummy = Instance {
            allocation: 1,
            world: 4,
            token: 7,
            scene: 5,
            attached: false,
            observed: false,
            issue: Issuance::default(),
            owner: Owner::Belt(registration),
        };
        let mut owned = HashMap::from([(1, dummy)]);
        let inspect = |owned: &mut _, submitted, actual| {
            release_plan(owned, 4, 1, Owner::Belt(registration), submitted, actual)
        };
        assert_eq!(inspect(&mut owned, false, None), Release::Pending);
        assert_eq!(inspect(&mut owned, false, Some(Absent)), Release::Pending);
        assert_eq!(
            inspect(&mut owned, false, Some(Present(7))),
            Release::Submitted
        );
        assert_eq!(inspect(&mut owned, true, None), Release::Pending);
        assert_eq!(
            inspect(&mut owned, true, Some(Present(7))),
            Release::Pending
        );
        assert_eq!(inspect(&mut owned, true, Some(Absent)), Release::Gone);
        assert!(owned.is_empty());

        owned.insert(
            1,
            Instance {
                observed: true,
                ..dummy
            },
        );
        assert_eq!(inspect(&mut owned, false, Some(Absent)), Release::Gone);
        assert!(owned.is_empty());
        owned.insert(1, dummy);
        assert_eq!(
            inspect(&mut owned, false, Some(Present(8))),
            Release::Replaced
        );
        assert!(owned.is_empty());
        owned.insert(1, dummy);
        assert_eq!(inspect(&mut owned, false, Some(Expired)), Release::Gone);
        assert!(owned.is_empty());
        owned.insert(1, Instance { world: 9, ..dummy });
        assert_eq!(
            inspect(&mut owned, false, Some(Present(7))),
            Release::Replaced
        );
        assert_eq!(owned[&1].world, 9);
        owned.insert(
            1,
            Instance {
                owner: Owner::Private(2),
                ..dummy
            },
        );
        assert_eq!(inspect(&mut owned, true, Some(Absent)), Release::Replaced);
        assert!(owned[&1].owner == Owner::Private(2));
    }
}
