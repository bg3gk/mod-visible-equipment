//! Cooperative writes to shared game fields. The Host resolves the storage
//! family and ranges. Only the registered ECS callback resolves live data.
use super::{Attachment, Handle, Row, Step, World, actor::Part, session, valid};
use gatekit_sdk::{
    bindings::Instance,
    fields::{BindingPhase, FieldLease, FieldRange, FieldSet, FieldToken},
};
use std::{
    hash::{BuildHasher, RandomState},
    mem::offset_of,
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
};

impl World<'_> {
    pub(crate) fn shared_edits(self) -> bool {
        session::owns_callback(self) && session::binding_world().is_some()
    }
}

const fn after(step: Step) -> BindingPhase {
    BindingPhase {
        key: session::key(step as usize),
        phase: 2,
    }
}
const ROW: &[BindingPhase] = &[after(Step::Visibility)];
const MASK: &[BindingPhase] = &[after(Step::Equipment), after(Step::Timeline)];
const MOUNT: &[BindingPhase] = &[after(Step::Equipment), after(Step::Visual)];
const RANGES: &[FieldRange] = &[
    FieldRange {
        offset: offset_of!(Attachment, source_index) as u32,
        length: (offset_of!(Attachment, flags) - offset_of!(Attachment, source_index)) as u32,
    },
    FieldRange {
        offset: offset_of!(Attachment, source_type) as u32,
        length: 2,
    },
    FieldRange {
        offset: offset_of!(Attachment, offset) as u32,
        length: size_of::<glam::Vec3>() as u32,
    },
];

#[derive(Clone, Copy)]
pub(super) enum Target {
    Row { actor: Handle, key: u8 },
    Mask(Part),
    Mount { parent: Part, child: Part },
}

impl Target {
    fn set(self, world: u64, generation: u64) -> Option<FieldSet<'static>> {
        if world == 0 || generation == 0 {
            return None;
        }
        let mut instance = Instance {
            world,
            generation,
            ..Instance::default()
        };
        // Never use a memory address as the shared storage key. Model and rig
        // tokens describe this provider's publication for revalidation only.
        static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        Some(match self {
            Self::Row { actor, key } if valid(actor) && (3..=6).contains(&key) => {
                instance.entity = actor;
                FieldSet {
                    family: "bg3.ecl.equipment.visibility-row",
                    subkey: u64::from(key),
                    instance,
                    representation: "visibility-row-v1",
                    ranges: &[FieldRange {
                        offset: 0,
                        length: size_of::<Row>() as u32,
                    }],
                    phases: ROW,
                }
            }
            Self::Mask(visual) if valid(visual.handle) && visual.model != 0 => {
                instance.entity = visual.handle;
                instance.model = KEY.hash_one(visual.model_key()).max(1);
                instance.skeleton = KEY.hash_one(visual.skeleton_key()).max(1);
                FieldSet {
                    family: "bg3.ecl.invisibility-attachment",
                    subkey: 0,
                    instance,
                    representation: "attachment-mask-u8",
                    ranges: &[FieldRange {
                        offset: 0,
                        length: 1,
                    }],
                    phases: MASK,
                }
            }
            Self::Mount { parent, child }
                if valid(child.handle)
                    && valid(parent.handle)
                    && parent.handle != child.handle
                    && parent.model != 0
                    && child.model != 0 =>
            {
                instance.entity = child.handle;
                instance.model = KEY.hash_one((parent.model_key(), child.model_key())).max(1);
                instance.skeleton = KEY
                    .hash_one((parent.skeleton_key(), child.skeleton_key()))
                    .max(1);
                FieldSet {
                    family: "bg3.ls.visual.attachment",
                    subkey: parent.handle,
                    instance,
                    representation: "visual-attachment-v1",
                    ranges: RANGES,
                    phases: MOUNT,
                }
            }
            _ => return None,
        })
    }

    pub(super) fn acquire(self) -> Option<Grant> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let world = session::binding_world()?;
        let generation = NEXT.fetch_add(1, Ordering::Relaxed);
        let set = self.set(world, generation)?;
        let instance = set.instance;
        let lease = crate::host::claim(set);
        #[cfg(feature = "fx-trace")]
        let trace = Trace::observe(self, set, lease.is_some());
        Some(Grant {
            lease: lease?,
            instance,
            #[cfg(feature = "fx-trace")]
            _trace: trace,
        })
    }
}

/// Keep this value with the original observation until restoration or expiry.
pub(super) struct Grant {
    lease: FieldLease,
    instance: Instance,
    // Fields drop in declaration order. Log release after the SDK call.
    #[cfg(feature = "fx-trace")]
    _trace: Option<Trace>,
}
impl Grant {
    pub(super) fn permit(&self) -> Permit {
        Permit {
            token: self.lease.token(),
            instance: self.instance,
        }
    }
    pub(super) fn current(&self) -> bool {
        self.permit().current()
    }
}

/// A frame-local contact plan cannot extend the claim lifetime.
#[derive(Clone, Copy)]
pub(super) struct Permit {
    token: FieldToken,
    instance: Instance,
}
impl Permit {
    pub(super) fn current(self) -> bool {
        session::binding_world() == Some(self.instance.world)
            && crate::host::current(self.token, self.instance)
    }
}

#[cfg(feature = "fx-trace")]
struct Trace {
    family: &'static str,
    subkey: u64,
    instance: Instance,
}

#[cfg(feature = "fx-trace")]
impl Trace {
    fn observe(target: Target, set: FieldSet<'static>, claimed: bool) -> Option<Self> {
        // Reserve space for every matching release. An owner conflict on
        // one family must not consume the evidence budget for another.
        static CLAIMS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
        static DENIALS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
        let index = match target {
            Target::Row { .. } => 0,
            Target::Mask(_) => 1,
            Target::Mount { .. } => 2,
        };
        let (counts, limit, action) = if claimed {
            (&CLAIMS, 64, "claim")
        } else {
            (&DENIALS, 8, "deny")
        };
        let n = counts[index].fetch_add(1, Ordering::Relaxed);
        if n >= limit {
            if n == limit {
                crate::log(format!(
                    "Field family={} {action} sample limit={limit}",
                    set.family
                ));
            }
            return None;
        }
        let Instance {
            world,
            generation,
            entity,
            model,
            skeleton,
        } = set.instance;
        crate::log(format!(
            "Field {action} family={} world={world} generation={generation} entity={entity:x} subkey={:x} model={model:x} skeleton={skeleton:x}",
            set.family, set.subkey
        ));
        if claimed {
            Some(Self {
                family: set.family,
                subkey: set.subkey,
                instance: set.instance,
            })
        } else {
            None
        }
    }
}

#[cfg(feature = "fx-trace")]
impl Drop for Trace {
    fn drop(&mut self) {
        crate::log(format!(
            "Field release family={} world={} generation={} entity={:x} subkey={:x}",
            self.family,
            self.instance.world,
            self.instance.generation,
            self.instance.entity,
            self.subkey
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranges(set: &FieldSet<'_>) -> Vec<(u32, u32)> {
        set.ranges.iter().map(|r| (r.offset, r.length)).collect()
    }
    fn phases(set: &FieldSet<'_>) -> Vec<(u64, u32)> {
        set.phases.iter().map(|p| (p.key, p.phase)).collect()
    }

    #[test]
    fn field_sets_follow_native_slots_and_keep_independent_fields_disjoint() {
        for key in 3..=6 {
            let row = Target::Row { actor: 9, key }.set(1, 2).unwrap();
            assert_eq!((row.instance.entity, row.subkey), (9, u64::from(key)));
            assert_eq!(ranges(&row), [(0, 16)]);
            assert_eq!(phases(&row), [(2, 2)]);
        }
        let parent = Part {
            handle: 9,
            model: 44,
            ..Default::default()
        };
        let child = Part {
            handle: 12,
            model: 55,
            ..Default::default()
        };
        let attachment = Target::Mount { parent, child }.set(1, 3).unwrap();
        assert_eq!((attachment.instance.entity, attachment.subkey), (12, 9));
        assert_eq!(ranges(&attachment), [(8, 16), (28, 2), (36, 12)]);
        assert_eq!(phases(&attachment), [(3, 2), (4, 2)]);
        let mask = Target::Mask(child).set(1, 4).unwrap();
        assert_ne!(mask.family, attachment.family);
        assert_eq!((mask.instance.entity, mask.subkey), (12, 0));
        assert_eq!(ranges(&mask), [(0, 1)]);
        assert_eq!(phases(&mask), [(3, 2), (5, 2)]);
        let replacement = Target::Mask(Part { bones: 77, ..child }).set(1, 5).unwrap();
        assert_eq!(replacement.instance.model, mask.instance.model);
        assert_ne!(replacement.instance.skeleton, mask.instance.skeleton);
    }

    #[test]
    fn stale_or_unscoped_requests_cannot_claim_a_field() {
        let row = Target::Row { actor: 9, key: 3 };
        assert!(row.set(0, 1).is_none());
        assert!(row.set(1, 0).is_none());
        assert!(row.acquire().is_none());
        assert!(Target::Row { actor: 0, key: 3 }.set(1, 1).is_none());
        assert!(Target::Row { actor: 9, key: 2 }.set(1, 1).is_none());
        assert!(Target::Mask(Part::default()).set(1, 1).is_none());
    }
}
