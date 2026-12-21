//! Lifetime and camera opacity of client effects created by this mod.
//! The manager executes queued commands later. Suppress both views before
//! returning the handle to it, including when its queue is busy.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::engine::{
    belt::StartError,
    ecs::{ComponentState, Issuance},
    *,
};
use glam::{Quat, Vec3};
use std::mem::offset_of;
use std::mem::transmute;
use windows_sys::Win32::System::Threading::{
    CRITICAL_SECTION, LeaveCriticalSection, TryEnterCriticalSection,
};

// ls::EffectComponent's per-camera overrides, as used for linked effects by BG3.
#[repr(C)]
struct Effect {
    methods: usize,
    job: usize,
    entity: Handle,
    resource: usize,
    timeline: usize,
    initialized: u8,
    override_fade: u8,
    flags: u16,
    names_and_state: [u8; 12],
    sound: Handle,
    parent: Handle,
    opacity: [f32; 2],
    shadows: [u8; 2],
    construction: usize,
    flags_and_salt: u16,
}
const _: () = {
    assert!(offset_of!(Effect, override_fade) == 0x29);
    assert!(offset_of!(Effect, opacity) == 0x48);
    assert!(offset_of!(Effect, shadows) == 0x50);
    assert!(offset_of!(Effect, flags_and_salt) == 0x60);
    assert!(size_of::<Effect>() == 0x68);
};

#[derive(Default)]
#[repr(C)]
struct Instance {
    id: Handle,
    world: usize,
    spare: [Handle; 12],
}
#[repr(C)]
struct Command {
    input: [u8; 16],
    operation: u8,
    salt: u32,
    effect: Handle,
}
#[repr(C)]
struct Queue {
    data: *mut Command,
    capacity: u32,
    count: u32,
    head: i32,
    tail: i32,
}
const _: () = assert!(size_of::<Queue>() == 24 && size_of::<Command>() == 32);

fn manager(w: World) -> usize {
    w.system(w.system_id("ls::EffectsManager"))
}
unsafe fn retire(system: usize, handle: Handle, salt: u32) -> bool {
    struct Lock(*mut CRITICAL_SECTION);
    impl Drop for Lock {
        fn drop(&mut self) {
            unsafe { LeaveCriticalSection(self.0) }
        }
    }
    let cs = (system + 0x60) as *mut CRITICAL_SECTION;
    if TryEnterCriticalSection(cs) == 0 {
        return false;
    }
    let _guard = Lock(cs);
    let queue = &mut *((system + 0x48) as *mut Queue);
    if queue.data.is_null()
        || queue.count >= queue.capacity
        || queue.capacity > 1 << 20
        || queue.tail < 0
        || queue.tail as u32 >= queue.capacity
    {
        return false;
    }
    let slot = queue.data.add(if queue.count == 0 {
        0
    } else {
        queue.tail as usize
    });
    if (21..=24).contains(&(*slot).operation) {
        return false;
    }
    slot.write(Command {
        input: [0; 16],
        operation: DESTROY,
        salt,
        effect: handle,
    });
    if queue.count == 0 {
        queue.head = 0;
        queue.tail = 0
    }
    queue.count += 1;
    queue.tail = (queue.tail + 1) % queue.capacity as i32;
    true
}

const DESTROY: u8 = 2;
const READY: u16 = 0x008 | 0x200;
impl Effect {
    fn salt(&self) -> u32 {
        u32::from((self.flags_and_salt >> 6) & 127)
    }
    fn set_alpha(&mut self, alpha: [f32; 2]) -> bool {
        // BG3 reads both cameras from a single override. An invisible world
        // model can be on screen in the other player's half of a split view.
        let shadows = alpha.map(|v| u8::from(v > 0.));
        if self.flags & READY != READY
            || !alpha.iter().all(|v| (0.0..=1.0).contains(v))
            || (self.opacity == alpha && self.shadows == shadows && self.override_fade != 0)
        {
            return false;
        }
        self.opacity = alpha;
        self.shadows = shadows;
        self.override_fade = 1;
        true
    }
}

pub(in crate::engine) struct EffectTarget {
    pub prop: Handle,
    pub scene: usize,
    pub pose: Transform,
    pub light: u8,
    pub alpha: [f32; 2],
}

// Only play() issues a live token. Tests can also build an invalid token
// for queue accounting. No borrowed ECS data survives the callback.
#[cfg_attr(test, derive(Default))]
pub(in crate::engine) struct EffectLease {
    id: Handle,
    world: usize,
    scene: usize,
    prop: Handle,
    salt: Option<u32>,
    issue: Issuance,
    observed: bool,
    bound: bool,
}
#[cfg(feature = "fx-trace")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Publication {
    #[default]
    Unissued,
    Unknown,
    Absent,
    Replaced,
    Loading,
    Ready,
}

#[cfg(feature = "fx-trace")]
#[derive(Default)]
pub(crate) struct EffectSample {
    pub id: Handle,
    pub salt: Option<u32>,
    pub publication: Publication,
    pub override_alpha: Option<[f32; 2]>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EffectState {
    Loading,
    Playing,
    Lost,
}
// A reserved effect, its component and the renderer object are published
// independently. Only a verified withdrawal or replacement ends the lease.
fn published(observed: bool, state: Option<ComponentState>) -> Result<usize, EffectState> {
    match state {
        Some(ComponentState::Present(ptr)) => Ok(ptr),
        None => Err(EffectState::Loading),
        Some(ComponentState::Absent) if !observed => Err(EffectState::Loading),
        _ => Err(EffectState::Lost),
    }
}
impl EffectLease {
    fn issued(world: usize, out: &Instance) -> Result<Handle, StartError> {
        (world != 0 && out.world == world && valid(out.id))
            .then_some(out.id)
            .ok_or(StartError::Unconfirmed)
    }
    pub fn play(w: World, key: &str, target: &EffectTarget) -> Result<Self, StartError> {
        if w.size(w.ty("ls::EffectComponent")) != size_of::<Effect>()
            || !valid(target.prop)
            || target.scene == 0
            || key.is_empty()
        {
            return Err(StartError::Rejected);
        }
        let owner = target.prop;
        let scene = target.scene;
        let Transform {
            position: p,
            q,
            scale,
        } = target.pose;
        let size = scale.x;
        unsafe {
            let sys = manager(w);
            if sys == 0 {
                return Err(StartError::AwaitingInputs);
            }
            let level = w
                .component::<Handle>(owner, w.ty("ls::LevelComponent"))
                .as_ref()
                .copied()
                .unwrap_or(NULL_HANDLE);
            let mut out = Instance::default();
            let mut name = Name::make(key);
            if name.id == u32::MAX {
                return Err(StartError::AwaitingInputs);
            }
            let play: unsafe extern "system" fn(
                usize,
                *mut Instance,
                *const Name,
                Handle,
                usize,
                *const Vec3,
                *const Quat,
                f32,
            ) -> usize = transmute(at(build().play_effect));
            play(sys, &mut out, &name, level, scene, &p, &q, size);
            name.release();

            let id = Self::issued(w.ptr, &out)?;
            Ok(Self {
                id,
                issue: Issuance::capture(w, id),
                world: w.ptr,
                prop: owner,
                scene,
                salt: None,
                observed: false,
                bound: false,
            })
        }
    }

    fn component(&mut self, w: World) -> Result<*mut Effect, EffectState> {
        let ty = w.ty("ls::EffectComponent");
        if self.world != w.ptr || w.size(ty) != size_of::<Effect>() {
            return Err(EffectState::Lost);
        }
        let ptr = published(self.observed, self.issue.read(w, self.id, ty))? as *mut Effect;
        let c = unsafe { ptr.as_ref() }.ok_or(EffectState::Lost)?;
        self.matches(c).then_some(ptr).ok_or(EffectState::Lost)
    }

    fn matches(&self, c: &Effect) -> bool {
        c.entity == self.id && self.salt.is_none_or(|salt| salt == c.salt())
    }
    fn alpha(&self, w: World, ptr: *mut Effect, alpha: [f32; 2]) {
        if unsafe { (*ptr).set_alpha(alpha) } {
            w.mark_changed(self.id, w.ty("ls::EffectComponent"));
            #[cfg(feature = "fx-trace")]
            crate::log(format!("FX override id={:x} alpha={alpha:?}", self.id));
        }
    }
    pub fn update(&mut self, w: World, target: &EffectTarget) -> EffectState {
        if target.scene != self.scene || target.prop != self.prop || w.ptr != self.world {
            return EffectState::Lost;
        }
        let ptr = match self.component(w) {
            Ok(ptr) => ptr,
            Err(state) => return state,
        };
        self.observed = true;
        let c = unsafe { &*ptr };
        if c.flags & READY != READY {
            return EffectState::Loading;
        }
        self.salt = Some(c.salt());
        let Transform {
            position: p,
            q,
            scale,
        } = target.pose;
        let channel = target.light;
        let scene = target.scene;
        let visual_type = w.ty("ls::VisualComponent");
        let address = match published(self.bound, w.component_state(self.id, visual_type)) {
            Err(state) => {
                if state == EffectState::Loading {
                    self.alpha(w, ptr, target.alpha);
                }
                return state;
            }
            Ok(address) => address,
        };
        if w.size(visual_type) < size_of::<usize>() {
            return EffectState::Lost;
        }
        let original = unsafe { (address as *const *mut Visual).read_unaligned() };
        let view = unsafe { original.as_ref() };
        if !self.bound && view.is_none_or(|v| v.scene == 0 && v.index < 0) {
            self.alpha(w, ptr, target.alpha);
            return EffectState::Loading;
        }
        if !view.is_some_and(|v| !v.methods.is_null() && v.scene == scene) {
            return EffectState::Lost;
        }
        self.alpha(w, ptr, target.alpha);
        unsafe {
            let id = w.ty("ls::TransformComponent");
            if w.size(id) == size_of::<Transform>()
                && let Some(t) = w.component::<Transform>(self.id, id).as_mut()
            {
                *t = Transform {
                    position: p,
                    q,
                    scale,
                };
            }
            let ptr = visual(w, self.id);
            if ptr == original
                && let Some(v) = ptr.as_mut()
                && !v.methods.is_null()
                && v.scene == scene
            {
                v.inherit_light(channel);
                let methods = v.methods;
                let resize: unsafe extern "system" fn(*mut Visual, *const Vec3) =
                    transmute(*methods.add(4));
                let rotate: unsafe extern "system" fn(*mut Visual, *const Quat) =
                    transmute(*methods.add(3));
                let move_to: unsafe extern "system" fn(*mut Visual, *const Vec3) =
                    transmute(*methods.add(2));
                if v.transform.scale != scale {
                    resize(ptr, &scale);
                    if visual(w, self.id) != original {
                        return EffectState::Lost;
                    }
                }
                rotate(ptr, &q);
                if visual(w, self.id) != original {
                    return EffectState::Lost;
                }
                move_to(ptr, &p);
            } else {
                return EffectState::Lost;
            }
        }
        self.bound = true;
        EffectState::Playing
    }
    pub fn observed(&self) -> bool {
        self.observed
    }
    pub(in crate::engine) fn handle(&self) -> Handle {
        self.id
    }
    pub(in crate::engine) fn retire_checked(
        &mut self,
        w: World,
        submitted: bool,
    ) -> props::Release {
        use props::Release;
        if self.world != w.ptr {
            return Release::Replaced;
        }
        let ty = w.ty("ls::EffectComponent");
        if w.size(ty) != size_of::<Effect>() {
            return Release::Pending;
        }
        let state = self.issue.read(w, self.id, ty);
        // The size check and ECS lookup establish a live Effect for this pass.
        unsafe {
            self.retire_step(
                state,
                submitted,
                |lease, ptr| lease.alpha(w, ptr, [0.; 2]),
                |id, salt| {
                    let sys = manager(w);
                    sys != 0 && retire(sys, id, salt)
                },
            )
        }
    }

    /// A present component must be readable as an Effect until suppression.
    unsafe fn retire_step(
        &mut self,
        state: Option<ComponentState>,
        submitted: bool,
        suppress: impl FnOnce(&Self, *mut Effect),
        queue: impl FnOnce(Handle, u32) -> bool,
    ) -> props::Release {
        use props::Release;
        let ptr = match state {
            None => return Release::Pending,
            Some(ComponentState::Absent) if !submitted && !self.observed => {
                return Release::Pending;
            }
            Some(ComponentState::Expired | ComponentState::Absent) => return Release::Gone,
            Some(ComponentState::Present(ptr)) => ptr as *mut Effect,
        };
        let c = unsafe { &*ptr };
        if !self.matches(c) {
            return Release::Replaced;
        }
        // First publication may happen after the prop has already gone.
        // Record it even when the manager cannot accept the stop yet.
        self.observed = true;
        let salt = c.salt();
        if c.flags & READY == READY {
            self.salt = Some(salt);
        }
        // Construction can finish after destruction was queued. Suppress
        // a still-owned emitter on publication without queuing a second stop.
        suppress(self, ptr);
        if !submitted && queue(self.id, salt) {
            self.salt = Some(salt);
            Release::Submitted
        } else {
            Release::Pending
        }
    }
    #[cfg(feature = "fx-trace")]
    pub fn diagnostic(&self, w: World) -> EffectSample {
        let mut sample = EffectSample {
            id: self.id,
            salt: self.salt,
            publication: Publication::Unknown,
            override_alpha: None,
        };
        let ty = w.ty("ls::EffectComponent");
        if self.world != w.ptr || w.size(ty) != size_of::<Effect>() {
            return sample;
        }
        let mut issue = self.issue;
        sample.publication = match issue.read(w, self.id, ty) {
            None => Publication::Unknown,
            Some(ComponentState::Absent) => Publication::Absent,
            Some(ComponentState::Expired) => Publication::Replaced,
            Some(ComponentState::Present(ptr)) => {
                let c = unsafe { &*(ptr as *const Effect) };
                if !self.matches(c) {
                    Publication::Replaced
                } else {
                    sample.override_alpha = (c.override_fade != 0).then_some(c.opacity);
                    if c.flags & READY == READY {
                        Publication::Ready
                    } else {
                        Publication::Loading
                    }
                }
            }
        };
        sample
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn play_requires_a_valid_handle_in_the_issuing_world() {
        let mut instance = Instance {
            world: 42,
            id: 17,
            ..Default::default()
        };
        assert_eq!(EffectLease::issued(42, &instance), Ok(17));
        assert_eq!(
            EffectLease::issued(43, &instance),
            Err(StartError::Unconfirmed)
        );
        for id in [0, Handle::MAX, NULL_HANDLE] {
            instance.id = id;
            assert_eq!(
                EffectLease::issued(42, &instance),
                Err(StartError::Unconfirmed)
            );
        }
    }
    #[test]
    fn delayed_publication_does_not_require_a_second_effect() {
        use ComponentState::*;
        for observed in [false, true] {
            assert_eq!(published(observed, None), Err(EffectState::Loading));
            assert_eq!(published(observed, Some(Present(17))), Ok(17));
            assert_eq!(published(observed, Some(Expired)), Err(EffectState::Lost));
        }
        assert_eq!(published(false, Some(Absent)), Err(EffectState::Loading));
        assert_eq!(published(true, Some(Absent)), Err(EffectState::Lost));
    }

    #[test]
    fn a_recycled_effect_with_the_same_handle_is_not_ours() {
        let lease = EffectLease {
            id: 7,
            world: 8,
            scene: 9,
            prop: 10,
            salt: Some(13),
            issue: Issuance::default(),
            observed: true,
            bound: true,
        };
        let mut c: Effect = unsafe { std::mem::zeroed() };
        c.entity = 7;
        c.flags_and_salt = 13 << 6;
        assert!(lease.matches(&c));
        c.flags_and_salt = 14 << 6;
        assert!(!lease.matches(&c));
        c.entity = 8;
        c.flags_and_salt = 13 << 6;
        assert!(!lease.matches(&c));
    }

    #[test]
    fn publication_during_retirement_survives_a_busy_queue() {
        use ComponentState::*;
        use props::Release;
        let mut c: Effect = unsafe { std::mem::zeroed() };
        c.entity = 27;
        c.flags_and_salt = 7 << 6;
        for flags in [0, READY] {
            c.flags = flags;
            let mut lease = EffectLease {
                id: c.entity,
                ..Default::default()
            };
            let pending = |lease: &mut EffectLease, state| unsafe {
                lease.retire_step(state, false, |_, _| unreachable!(), |_, _| unreachable!())
            };
            assert_eq!(pending(&mut lease, Some(Absent)), Release::Pending);
            let state = Some(Present(std::ptr::from_mut(&mut c) as usize));
            let first = unsafe {
                lease.retire_step(
                    state,
                    false,
                    |_, ptr| {
                        (*ptr).set_alpha([0.; 2]);
                    },
                    |id, salt| {
                        assert_eq!((id, salt), (27, 7));
                        false
                    },
                )
            };
            assert_eq!(first, Release::Pending);
            assert_eq!(pending(&mut lease, None), Release::Pending);
            assert_eq!(pending(&mut lease, Some(Absent)), Release::Gone);
        }
    }

    #[test]
    fn a_busy_queue_never_transfers_suppression_to_a_recycled_effect() {
        use ComponentState::*;
        use props::Release;
        let mut c: Effect = unsafe { std::mem::zeroed() };
        c.entity = 42;
        c.flags = READY;
        c.flags_and_salt = 12 << 6;
        c.opacity = [1., 0.25];
        let mut lease = EffectLease {
            id: c.entity,
            ..Default::default()
        };
        let retire = |lease: &mut EffectLease, c: &mut Effect| unsafe {
            lease.retire_step(
                Some(Present(std::ptr::from_mut(c) as usize)),
                false,
                |_, ptr| {
                    (*ptr).set_alpha([0.; 2]);
                },
                |_, _| false,
            )
        };
        assert_eq!(retire(&mut lease, &mut c), Release::Pending);
        assert_eq!(c.opacity, [0.; 2]);
        c.flags_and_salt = 13 << 6;
        c.opacity = [0.5, 1.];
        assert_eq!(retire(&mut lease, &mut c), Release::Replaced);
        assert_eq!(c.opacity, [0.5, 1.]);
    }

    #[test]
    fn construction_after_stop_hides_both_cameras_without_submitting_twice() {
        use ComponentState::*;
        use props::Release;
        let mut c: Effect = unsafe { std::mem::zeroed() };
        c.entity = 27;
        c.flags_and_salt = 7 << 6;
        c.opacity = [0.3, 1.];
        let mut lease = EffectLease {
            id: c.entity,
            ..Default::default()
        };
        let mut submissions = 0;
        let mut advance = |submitted, state| unsafe {
            lease.retire_step(
                state,
                submitted,
                |_, ptr| {
                    (*ptr).set_alpha([0.; 2]);
                },
                |id, salt| {
                    assert_eq!((id, salt), (27, 7));
                    submissions += 1;
                    true
                },
            )
        };
        let present = |c: &mut Effect| Some(Present(std::ptr::from_mut(c) as usize));
        assert_eq!(advance(false, present(&mut c)), Release::Submitted);
        assert_eq!(c.opacity, [0.3, 1.]);
        c.flags = READY;
        assert_eq!(advance(true, present(&mut c)), Release::Pending);
        assert_eq!(c.opacity, [0.; 2]);
        assert_eq!(c.shadows, [0; 2]);
        assert_eq!(advance(true, None), Release::Pending);
        assert_eq!(advance(true, Some(Absent)), Release::Gone);
        assert_eq!(submissions, 1);
    }

    #[test]
    fn camera_opacity_is_independent_of_playback() {
        // Effect contains only scalar fields.
        let mut c: Effect = unsafe { std::mem::zeroed() };
        assert!(!c.set_alpha([0., 1.]));
        c.flags = READY;
        c.flags_and_salt = 0xfacd;
        let salt = c.salt();
        for alpha in [[0., 1.], [0.4, 0.], [1., 1.], [0., 0.]] {
            assert!(c.set_alpha(alpha));
            assert_eq!(c.opacity, alpha);
            assert_eq!(c.override_fade, 1);
            assert_eq!(c.salt(), salt);
            assert_eq!(c.shadows, alpha.map(|v| u8::from(v > 0.)));
            assert!(!c.set_alpha(alpha));
        }
        c.shadows = [1; 2];
        assert!(c.set_alpha([0.; 2]));
        assert_eq!(c.shadows, [0; 2]);
        assert!(!c.set_alpha([1., f32::NAN]));
        assert_eq!(c.opacity, [0.; 2]);
    }
}
