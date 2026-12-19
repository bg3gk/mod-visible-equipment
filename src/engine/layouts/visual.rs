//! Character and item visual layout. A socket is an index in a growable
//! game array. Resolve it again after every call that may resize the array.

use crate::engine::{Allocator, Array, Handle, Name, World, at, base, build, field, read};
use glam::{Mat4, Quat, Vec3};
use std::mem::{offset_of, transmute};
use std::ptr;

pub use ve_fit::Pose;

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Transform {
    pub q: Quat,
    pub position: Vec3,
    pub scale: Vec3,
}
impl Default for Transform {
    fn default() -> Self {
        Self {
            q: Quat::IDENTITY,
            position: Vec3::ZERO,
            scale: Vec3::ONE,
        }
    }
}
impl Transform {
    pub fn pose(self) -> Pose {
        Pose {
            position: self.position,
            rotation: self.q,
        }
    }
}

pub use ve_fit::Bounds;

#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Socket {
    pub transform: Transform,
    pub name: Name,
    pub constraint: i16,
    pub bone: i16,
    pub pos: i16,
    pub rot: i16,
    pub updated: i16,
    pub offset: Vec3,
    pub matrix: [f32; 9],
}
#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Bone {
    pub name: Name,
    pub parent: i16,
}
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct Rig {
    pub methods: *mut usize,
    pub ragdoll: Name,
    pub id: Name,
    pub rest: [u8; 0x30],
    pub bones: *mut Bone,
    pub groups: [u8; 0x40],
    pub sockets: Array<Socket>,
    pub count: u16,
}
#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct RigSlot {
    pub from: Name,
    pub to: Name,
    pub rig: *mut Rig,
}

#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Attachment {
    pub part: *mut Visual,
    pub source_index: i32,
    pub target_index: i32,
    pub target: Name,
    pub source: Name,
    pub flags: u32,
    pub source_type: u8,
    pub target_type: u8,
    pub other: Name,
    pub offset: Vec3,
}

#[repr(C)]
#[derive(Default, Copy, Clone, Debug)]
pub struct Visual {
    pub methods: *mut usize,
    pub transform: Transform,
    pub local: usize,
    pub scene: usize,
    pub world: Bounds,
    pub local_box: Bounds,
    pub min_lod: f32,
    pub max_lod: f32,
    pub index: i32,
    pub precision: usize,
    pub skeletons: *mut *mut RigSlot,
    pub capacity: u8,
    pub count: u8,
    pub objects: Array<usize>,
    pub lod: Array<f32>,
    pub children: Array<Attachment>,
    pub parent: *mut Visual,
    pub resource: usize,
    pub rendering: [u8; 0x1f],
    pub light_channel: u8,
}
impl Visual {
    pub fn inherit_light(&mut self, channel: u8) {
        self.light_channel = channel
    }
    pub fn rig(&self) -> *mut Rig {
        if self.count == 0
            || self.count > self.capacity
            || self.count >= 32
            || self.skeletons.is_null()
        {
            return ptr::null_mut();
        }
        unsafe {
            let slot = field::<usize>(self.skeletons as usize, 0);
            field(slot, offset_of!(RigSlot, rig))
        }
    }
}

pub fn model(w: World, h: Handle) -> usize {
    let p = w.component::<usize>(h, w.ty("ls::VisualComponent"));
    if p.is_null() {
        0
    } else {
        unsafe { p.read_unaligned() }
    }
}
pub fn visual(w: World, h: Handle) -> *mut Visual {
    model(w, h) as *mut Visual
}
impl Rig {
    /// Requires a posed rig with a validated index in the current callback.
    pub(crate) unsafe fn bone_name(&self, index: usize) -> Name {
        debug_assert!(index < self.count as usize);
        unsafe { (*self.bones.add(index)).name }
    }
}
// For a private mount require one unambiguous link and exclusive use of
// its target index. A transient second child can still reference the slot.
pub(in crate::engine) fn attachment(
    root: &Visual,
    child: usize,
    target: Option<i32>,
) -> *mut Attachment {
    if child == 0 || !root.children.valid(512) {
        return std::ptr::null_mut();
    }
    let mut selected = std::ptr::null_mut::<Attachment>();
    unsafe {
        for i in 0..root.children.count as usize {
            let a = root.children.data.add(i);
            if (*a).part as usize == child {
                if target.is_none() {
                    return a;
                }
                if !selected.is_null() {
                    return std::ptr::null_mut();
                }
                selected = a;
            } else if (*a).target_type == 2 && target == Some((*a).target_index) {
                return std::ptr::null_mut();
            }
        }
    }
    selected
}
pub(crate) fn resource_name(v: &Visual) -> Name {
    unsafe { field::<Name>(v.resource, 0x20) }
}
pub fn resource(v: &Visual) -> String {
    if v.resource == 0 {
        return String::new();
    }
    resource_name(v).text()
}

pub fn posed(rig: *const Rig) -> bool {
    base() != 0 && posed_at(rig, at(build().pose))
}
pub(in crate::engine) fn posed_at(rig: *const Rig, pose: usize) -> bool {
    if pose == 0 || !rig.is_aligned() || !read(rig as usize, size_of::<Rig>()) {
        return false;
    }
    unsafe {
        let r = &*rig;
        !r.methods.is_null()
            && field::<usize>(r.methods as usize, 80) == pose
            && (1..=2048).contains(&r.count)
            && r.bones.is_aligned()
            && read(r.bones as usize, size_of::<Bone>() * r.count as usize)
    }
}

// DirectX uses row vectors. Loading the same bytes as columns in glam
// transposes the matrix and preserves both the rotation and translation.
fn decompose(matrix: Mat4) -> Option<Pose> {
    if !matrix.is_finite() || matrix.determinant().abs() < 1e-12 {
        return None;
    }
    let (_, rotation, position) = matrix.to_scale_rotation_translation();
    if !rotation.is_finite() || rotation.length_squared() < 1e-8 {
        return None;
    }
    Some(Pose {
        position,
        rotation: rotation.normalize(),
    })
}

pub fn bone_pose(rig: &Rig, index: i32) -> Option<Pose> {
    if index < 0 || index >= i32::from(rig.count) || index > i16::MAX as i32 || base() == 0 {
        return None;
    }
    let pose: unsafe extern "system" fn(*const Rig, i16, *mut Mat4) -> u8 =
        unsafe { transmute(at(build().pose)) };
    let mut m = Mat4::ZERO;
    if unsafe { pose(rig, index as i16, &mut m) } == 0 {
        return None;
    }
    decompose(m)
}

pub fn bone_world(root: &Visual, index: i32) -> Option<Pose> {
    let rig = root.rig();
    if !posed(rig) {
        return None;
    }
    let mut pose = bone_pose(unsafe { &*rig }, index)?;
    pose.position *= root.transform.scale;
    let result = root.transform.pose().compose(pose);
    (result.position.is_finite() && result.rotation.is_finite()).then_some(result)
}

// Reusing a name does not transfer ownership. The provider validates the
// complete attachment pair before changing an existing socket.
pub(in crate::engine) fn reserve_socket(rig: &mut Rig, label: &str, bone: i32) -> i32 {
    let entries = &mut rig.sockets;
    if !entries.valid(4096) || bone < 0 || bone >= i32::from(rig.count) || bone > i16::MAX as i32 {
        return -1;
    }
    unsafe {
        for (i, s) in entries.view().iter().enumerate() {
            if s.name.text() == label {
                return i as i32;
            }
        }
        let count = entries.count;
        if count >= 4095 || !entries.reserve(&Allocator::new(), count + 1) {
            return -1;
        }
        let name = Name::make(label);
        if name.id == u32::MAX {
            return -1;
        }
        entries.data.add(count as usize).write(Socket {
            name,
            bone: bone as i16,
            constraint: -1,
            updated: -1,
            matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
            ..Default::default()
        });
        entries.count = count + 1;
        count as i32
    }
}

const _: () = {
    assert!(size_of::<Transform>() == 40 && align_of::<Transform>() == 4);
    assert!(size_of::<Attachment>() == 48 && size_of::<Socket>() == 104);
    assert!(offset_of!(Visual, children) == 0xb8 && offset_of!(Rig, count) == 0x98);
    assert!(offset_of!(Visual, light_channel) == 0xf7 && size_of::<Visual>() == 0xf8);
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directx_pose() {
        let m = Mat4::from_cols_array(&[
            0., 2., 0., 0., -3., 0., 0., 0., 0., 0., 4., 0., 4., 5., 6., 1.,
        ]);
        let pose = decompose(m).unwrap();
        assert_eq!(pose.position, Vec3::new(4., 5., 6.));
        assert!((pose.rotation * Vec3::X).abs_diff_eq(Vec3::Y, 1e-5));
        assert!(decompose(Mat4::ZERO).is_none());
    }
}
