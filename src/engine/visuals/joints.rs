//! Both endpoints form one lease. A game-side change to either socket
//! withdraws permission to animate or restore the entire attachment.
use crate::engine::*;
use glam::{Quat, Vec3};

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Bone {
    name: Name,
    index: i32,
    label: Name,
}
impl Bone {
    fn new(index: i32, name: Name, rig: &Rig) -> Option<Self> {
        if !(0..i32::from(rig.count)).contains(&index) {
            return None;
        }
        let label = rig.bone_label(index as usize);
        (label != Name::default()).then_some(Self { index, name, label })
    }
    fn alias(self) -> Option<String> {
        if self.name == self.label || self.name == Name::default() {
            return Some(String::new());
        }
        let text = self.name.text();
        (!text.is_empty()).then_some(text)
    }
    fn original(self, alias: &str) -> Option<Original> {
        if alias.is_empty() {
            return Some(Original {
                name: self.name,
                owned: false,
            });
        }
        let name = Name::make(alias);
        (name != Name::default()).then_some(Original { name, owned: true })
    }
    fn current(self, rig: &Rig) -> bool {
        rig.bone_label(self.index as usize) == self.label
    }
}

// An attachment may use an alias instead of the rig's canonical label.
// The last reference can disappear while a private socket is installed.
struct Original {
    name: Name,
    owned: bool,
}
impl Drop for Original {
    fn drop(&mut self) {
        if self.owned {
            self.name.release()
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct Native {
    source: Bone,
    target: Bone,
    offset: [u32; 3],
}
impl Native {
    pub fn read(a: Attachment, from: &Rig, to: &Rig) -> Option<Self> {
        if a.source_type != 1 || a.target_type != 1 || !a.offset.is_finite() {
            return None;
        }
        Some(Self {
            source: Bone::new(a.source_index, a.source, from)?,
            target: Bone::new(a.target_index, a.target, to)?,
            offset: a.offset.to_array().map(f32::to_bits),
        })
    }
    pub fn bone(self) -> i32 {
        self.target.index
    }
    pub fn offset(self) -> Vec3 {
        Vec3::from_array(self.offset.map(f32::from_bits))
    }
    #[cfg(test)]
    pub fn fixture(bone: i32) -> Self {
        Self {
            target: Bone {
                index: bone,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    pub fn install<'a>(
        self,
        resolve: impl Fn() -> Option<(&'a Visual, &'a Visual)>,
        bone: i32,
        fitted_label: Option<&str>,
        label: &str,
        transform: Transform,
        swing: bool,
    ) -> Option<Sockets> {
        let (root, child) = resolve()?;
        let original = root.link(child)?;
        if root.rig() == child.rig()
            || Self::read(original, child.skeleton()?, root.skeleton()?)? != self
        {
            return None;
        }
        let target_alias = self.target.alias()?;
        let source_alias = self.source.alias()?;
        let fitted = root.skeleton()?.bone_label(usize::try_from(bone).ok()?);
        if fitted == Name::default()
            || (bone != self.target.index && fitted.text() != fitted_label?)
        {
            return None;
        }
        let target = Endpoint::reserve(root, label, bone, fitted)?;
        let source = if swing
            && let key = original.source.text()
            && key.starts_with("Dummy_")
        {
            let (_, child) = resolve()?;
            Endpoint::reserve(
                child,
                &format!("VE_Carry_{key}"),
                self.source.index,
                self.source.label,
            )
        } else {
            None
        };
        // Reserving either socket may have relocated storage. The native
        // attachment and both rigs must still agree before the first write.
        let (root, child) = resolve()?;
        let to = root.skeleton()?;
        let from = child.skeleton()?;
        let proof = Proof {
            native: self,
            target,
            source,
        };
        proof.commit(root, child, from, to, transform)?;
        Some(Sockets {
            source_alias,
            target_alias,
            proof,
        })
    }
}

#[derive(Clone, Copy)]
struct Endpoint {
    index: i32,
    name: Name,
    bone: i16,
    label: Name,
}
impl Endpoint {
    fn reserve(model: &Visual, label: &str, bone: i32, expected: Name) -> Option<Self> {
        if model.skeleton()?.bone_label(usize::try_from(bone).ok()?) != expected {
            return None;
        }
        let rig = unsafe { model.rig().as_mut()? };
        let index = reserve_socket(rig, label, bone);
        if index < 0 {
            return None;
        }
        let entry = unsafe { rig.sockets.view().get(index as usize)? };
        Some(Self {
            index,
            name: entry.name,
            bone: bone as i16,
            label: expected,
        })
    }
    fn current(self, rig: &Rig) -> bool {
        self.bone >= 0 && rig.bone_label(self.bone as usize) == self.label
    }
    fn reserved(self, rig: &Rig) -> Option<*mut Socket> {
        rig.named_socket(self.index, self.name)?;
        self.current(rig)
            .then(|| unsafe { rig.sockets.data.add(self.index as usize) })
    }
    fn unoccupied(self, child: &Visual) -> bool {
        child.children.valid(512)
            && !unsafe { child.children.view() }
                .iter()
                .any(|peer| peer.target_type == 2 && peer.target_index == self.index)
    }
    fn owns(self, kind: u8, index: i32, name: Name, entry: Option<Socket>) -> bool {
        kind == 2
            && self.index == index
            && self.name == name
            && entry.is_some_and(|s| s.name == name && s.bone == self.bone)
    }
}

pub(super) struct Sockets {
    source_alias: String,
    target_alias: String,
    pub proof: Proof,
}
impl Sockets {
    pub fn restore<'a>(&self, resolve: impl FnOnce(Proof) -> Option<Mounted<'a>>) -> bool {
        let Some(target) = self.proof.native.target.original(&self.target_alias) else {
            return false;
        };
        let source = if self.proof.source.is_some() {
            let Some(name) = self.proof.native.source.original(&self.source_alias) else {
                return false;
            };
            Some(name)
        } else {
            None
        };
        // Alias creation calls the game's string table. Resolve the current
        // pair only after both original names are available.
        let Some(mounted) = resolve(self.proof) else {
            return false;
        };
        let a = unsafe { &mut *mounted.link };
        a.target.assign(target.name);
        a.target_index = self.proof.native.target.index;
        a.target_type = 1;
        a.offset = self.proof.native.offset();
        if let Some(source) = source {
            a.source.assign(source.name);
            a.source_index = self.proof.native.source.index;
            a.source_type = 1;
        }
        true
    }
}

#[derive(Clone, Copy)]
pub(super) struct Proof {
    native: Native,
    target: Endpoint,
    source: Option<Endpoint>,
}
impl Proof {
    fn commit(
        self,
        root: &Visual,
        child: &Visual,
        from: &Rig,
        to: &Rig,
        transform: Transform,
    ) -> Option<()> {
        let Self { source, target, .. } = self;
        let a = unsafe { attachment(root, child.key(), Some(target.index)).as_mut()? };
        if Native::read(*a, from, to)? != self.native {
            return None;
        }
        let target_entry = target.reserved(to)?;
        let source_entry = match source {
            Some(s) if s.unoccupied(child) => Some(s.reserved(from)?),
            Some(_) => return None,
            None => None,
        };
        unsafe {
            (*target_entry).bone = target.bone;
            (*target_entry).transform = transform;
            if let (Some(s), Some(entry)) = (source, source_entry) {
                (*entry).bone = s.bone;
                (*entry).transform = Transform::default();
            }
        }
        a.target.assign(target.name);
        a.target_type = 2;
        a.target_index = target.index;
        a.offset = Vec3::ZERO;
        if let Some(s) = source {
            a.source.assign(s.name);
            a.source_index = s.index;
            a.source_type = 2;
        }
        Some(())
    }
    pub fn movable(self) -> bool {
        self.source.is_some()
    }
    pub fn bone(self) -> usize {
        self.target.bone as usize
    }
    fn owns(&self, a: Attachment, target: Option<Socket>, source: Option<Socket>) -> bool {
        if a.offset != Vec3::ZERO
            || !self
                .target
                .owns(a.target_type, a.target_index, a.target, target)
        {
            return false;
        }
        match self.source {
            Some(expected) => expected.owns(a.source_type, a.source_index, a.source, source),
            None => {
                a.source_type == 1
                    && a.source_index == self.native.source.index
                    && a.source == self.native.source.name
            }
        }
    }
    pub fn resolve<'a>(&self, root: &'a Visual, child: &'a Visual) -> Option<Mounted<'a>> {
        self.checked(root, child, child.skeleton()?, root.skeleton()?)
    }

    fn checked<'a>(
        self,
        root: &'a Visual,
        child: &'a Visual,
        from: &'a Rig,
        to: &'a Rig,
    ) -> Option<Mounted<'a>> {
        let link = attachment(root, child.key(), Some(self.target.index));
        let a = unsafe { *link.as_ref()? };
        if !self.native.source.current(from)
            || !self.native.target.current(to)
            || !self.target.current(to)
            || self.source.is_some_and(|s| !s.unoccupied(child))
            || !self.owns(
                a,
                to.named_socket(a.target_index, a.target),
                self.source
                    .and_then(|_| from.named_socket(a.source_index, a.source)),
            )
        {
            return None;
        }
        Some(Mounted {
            link,
            from,
            to,
            source: self.source.map_or(-1, |s| s.index),
            target: self.target.index,
        })
    }
}
pub(super) struct Mounted<'a> {
    link: *mut Attachment,
    from: &'a Rig,
    to: &'a Rig,
    source: i32,
    target: i32,
}
impl Mounted<'_> {
    pub fn pose(&self) -> Transform {
        unsafe { (*self.to.sockets.data.add(self.target as usize)).transform }
    }

    pub fn place(&self, pose: Transform) {
        unsafe {
            let out = &mut (*self.to.sockets.data.add(self.target as usize)).transform;
            if *out != pose {
                *out = pose
            }
        }
    }
    pub fn movable(&self) -> bool {
        self.source >= 0
    }
    pub fn swing(&self, lag: Quat) {
        if self.movable() {
            unsafe {
                (*self.from.sockets.data.add(self.source as usize))
                    .transform
                    .q = lag;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn array<T>(items: &mut [T]) -> Array<T> {
        Array {
            data: items.as_mut_ptr(),
            count: items.len() as u32,
            capacity: items.len() as u32,
        }
    }

    fn rig(bones: &mut [crate::engine::Bone], sockets: &mut [Socket]) -> Rig {
        // Raw integer fields and pointers only. The fixture exercises the
        // native tables after the pose provider has validated both rigs.
        Rig {
            bones: bones.as_mut_ptr(),
            count: bones.len() as u16,
            sockets: array(sockets),
            ..unsafe { std::mem::zeroed() }
        }
    }

    #[test]
    fn a_private_socket_requires_both_exclusive_indices_and_the_fitted_bone() {
        let mut parent_bones = [crate::engine::Bone::default(); 2];
        parent_bones[0].name = Name { id: 40 };
        parent_bones[1].name = Name { id: 41 };
        let mut part_bones = [crate::engine::Bone::default()];
        part_bones[0].name = Name { id: 51 };
        let target = Endpoint {
            index: 0,
            name: Name { id: 80 },
            bone: 1,
            label: parent_bones[1].name,
        };
        let source = Endpoint {
            index: 0,
            name: Name { id: 81 },
            bone: 0,
            label: part_bones[0].name,
        };
        let mut targets = [Socket {
            name: target.name,
            bone: 0,
            ..Default::default()
        }];
        let mut sources = [Socket {
            name: source.name,
            bone: 0,
            ..Default::default()
        }];
        let mut to = rig(&mut parent_bones, &mut targets);
        let from = rig(&mut part_bones, &mut sources);
        let mut child = Visual::default();
        let mut other = Visual::default();
        let native = Attachment {
            part: &raw mut child,
            source: part_bones[0].name,
            target: parent_bones[0].name,
            source_type: 1,
            target_type: 1,
            offset: Vec3::X,
            ..Default::default()
        };
        let peer = Attachment {
            part: &raw mut other,
            target_type: 2,
            target_index: 0,
            ..Default::default()
        };
        let mut links = [native, peer];
        let root = Visual {
            children: array(&mut links),
            ..Default::default()
        };
        let proof = Proof {
            native: Native::read(native, &from, &to).unwrap(),
            target,
            source: Some(source),
        };
        let sockets = Sockets {
            source_alias: String::new(),
            target_alias: String::new(),
            proof,
        };
        let pose = Transform {
            position: Vec3::Y,
            ..Default::default()
        };
        // Reusing a label during a slot change cannot move the previous
        // child. Duplicate links are equally ambiguous.
        assert!(proof.commit(&root, &child, &from, &to, pose).is_none());
        links[1] = native;
        assert!(proof.commit(&root, &child, &from, &to, pose).is_none());
        links[1] = Attachment {
            target_index: 1,
            ..peer
        };
        let mut busy = [peer];
        child.children = array(&mut busy);
        assert!(proof.commit(&root, &child, &from, &to, pose).is_none());
        assert_eq!(targets[0].bone, 0);
        assert_eq!(targets[0].transform, Transform::default());
        assert_eq!(links[0].target, native.target);
        assert_eq!(links[0].offset, Vec3::X);

        child.children = Array::default();
        parent_bones[1].name = Name { id: 42 };
        assert!(proof.commit(&root, &child, &from, &to, pose).is_none());
        parent_bones[1].name = target.label;
        proof.commit(&root, &child, &from, &to, pose).unwrap();
        assert_eq!(targets[0].bone, 1);
        assert_eq!(targets[0].transform, pose);
        assert_eq!(links[0].target_type, 2);

        // A backing array move preserves a socket. Replacing only the fitted
        // bone in place must revoke both writes even if the native endpoints,
        // rig IDs, indices, counts and all allocation addresses still match.
        let mut moved = targets;
        to.sockets = array(&mut moved);
        let installed = proof.checked(&root, &child, &from, &to).unwrap();
        installed.place(Transform::default());
        assert_eq!(moved[0].transform, Transform::default());
        assert_eq!(targets[0].transform, pose);
        parent_bones[1].name = Name { id: 42 };
        assert!(proof.checked(&root, &child, &from, &to).is_none());
        assert!(!sockets.restore(|p| p.checked(&root, &child, &from, &to)));
        parent_bones[1].name = target.label;
        assert_eq!(to.bone_label(1), parent_bones[1].name);
        links[1] = peer;
        assert!(proof.checked(&root, &child, &from, &to).is_none());
        assert!(!sockets.restore(|p| p.checked(&root, &child, &from, &to)));
        assert_eq!(links[0].source_type, 2);
        assert_eq!(links[0].target_type, 2);
        links[1].target_index = 1;
        assert!(sockets.restore(|p| p.checked(&root, &child, &from, &to)));
        assert_eq!(links[0].source, native.source);
        assert_eq!(links[0].target, native.target);
        assert_eq!(links[0].offset, native.offset);
        assert!(!sockets.restore(|p| p.checked(&root, &child, &from, &to)));
    }

    #[test]
    #[ignore = "release timing of private socket validation on a sixteen-child parent"]
    fn socket_ownership_timings() {
        use std::{hint::black_box, time::Instant};
        const N: usize = 131072;
        let mut bones = [
            crate::engine::Bone {
                name: Name { id: 10 },
                parent: -1,
            },
            crate::engine::Bone {
                name: Name { id: 11 },
                parent: 0,
            },
        ];
        let mut parts = [crate::engine::Bone {
            name: Name { id: 12 },
            parent: -1,
        }];
        let mut targets = [Socket {
            name: Name { id: 31 },
            bone: 1,
            ..Default::default()
        }];
        let mut sources = [Socket {
            name: Name { id: 32 },
            bone: 0,
            ..Default::default()
        }];
        let to = rig(&mut bones, &mut targets);
        let from = rig(&mut parts, &mut sources);
        let mut children = [Visual::default(); 16];
        let mut links = std::array::from_fn::<_, 16, _>(|i| Attachment {
            part: &raw mut children[i],
            target_type: 2,
            target_index: (i + 1) as i32,
            ..Default::default()
        });
        let child = &children[6];
        let link = &mut links[6];
        link.target = targets[0].name;
        link.target_index = 0;
        link.source = sources[0].name;
        link.source_type = 2;
        let proof = Proof {
            native: Native {
                source: Bone::new(0, parts[0].name, &from).unwrap(),
                target: Bone::new(0, bones[0].name, &to).unwrap(),
                ..Default::default()
            },
            target: Endpoint {
                index: 0,
                name: link.target,
                bone: 1,
                label: bones[1].name,
            },
            source: Some(Endpoint {
                index: 0,
                name: link.source,
                bone: 0,
                label: parts[0].name,
            }),
        };
        let root = Visual {
            children: array(&mut links),
            ..Default::default()
        };
        let measure = |exclusive: bool| {
            let start = Instant::now();
            for _ in 0..N {
                let (parent, child, from, to) = black_box((&root, child, &from, &to));
                if exclusive {
                    assert!(proof.checked(parent, child, from, to).is_some());
                } else {
                    let a = parent.link(child).unwrap();
                    assert!(
                        proof.native.source.current(from)
                            && proof.native.target.current(to)
                            && proof.owns(
                                a,
                                to.named_socket(a.target_index, a.target),
                                from.named_socket(a.source_index, a.source)
                            )
                    );
                }
            }
            start.elapsed().as_secs_f64() * 1e9 / N as f64
        };
        measure(false);
        measure(true);
        for pair in 0..5 {
            let first = measure(pair % 2 != 0);
            let second = measure(pair % 2 == 0);
            let (pair_only, exclusive) = if pair % 2 == 0 {
                (first, second)
            } else {
                (second, first)
            };
            println!(
                "socket samples={N} pair={pair} pair_only_ns={pair_only:.2} exclusive_ns={exclusive:.2} delta_ns={:.2}",
                exclusive - pair_only
            );
        }
    }

    #[test]
    fn one_replaced_endpoint_expires_both_writes() {
        let target = Endpoint {
            index: 3,
            name: Name { id: 10 },
            label: Name { id: 20 },
            bone: 22,
        };
        let source = Endpoint {
            index: 5,
            name: Name { id: 12 },
            label: Name { id: 21 },
            bone: 17,
        };
        let mut lease = Proof {
            native: Native::default(),
            target,
            source: Some(source),
        };
        let attachment = Attachment {
            target_type: 2,
            source_type: 2,
            target_index: 3,
            source_index: 5,
            target: target.name,
            source: source.name,
            ..Default::default()
        };
        let t = Socket {
            name: target.name,
            bone: 22,
            ..Default::default()
        };
        let s = Socket {
            name: source.name,
            bone: 17,
            ..Default::default()
        };
        assert!(lease.owns(attachment, Some(t), Some(s)));
        for replacement in [
            Attachment {
                source_index: 6,
                ..attachment
            },
            Attachment {
                target_index: 6,
                ..attachment
            },
            Attachment {
                source_type: 1,
                ..attachment
            },
            Attachment {
                target_type: 1,
                ..attachment
            },
            Attachment {
                offset: Vec3::X,
                ..attachment
            },
        ] {
            assert!(!lease.owns(replacement, Some(t), Some(s)))
        }
        assert!(!lease.owns(attachment, Some(t), Some(Socket { bone: 18, ..s })));
        let other = Name { id: 13 };
        assert!(!lease.owns(
            Attachment {
                target: other,
                ..attachment
            },
            Some(Socket { name: other, ..t }),
            Some(s)
        ));
        lease.source = None;
        lease.native.source = Bone {
            index: 5,
            name: source.name,
            label: source.name,
        };
        let static_source = Attachment {
            source_type: 1,
            ..attachment
        };
        assert!(lease.owns(static_source, Some(t), None));
        assert!(!lease.owns(
            Attachment {
                source: other,
                ..static_source
            },
            Some(t),
            None
        ));
    }
}
