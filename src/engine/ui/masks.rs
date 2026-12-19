//! Attachment masks run in the client system callback. Creation and removal
//! are commands. Cancellation may precede publication of the created field.
use super::{
    Record, State,
    visibility::{Gap, publication},
};
use crate::engine::fields::{Grant, Target};
use crate::engine::{Id, Visual, World, actor::Part, ecs::ComponentState, valid, writable};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Requested,
    Existing(usize),
    Created(usize),
    Cleared(usize),
    Removing(usize),
}

pub(super) struct Mask {
    grant: Grant,
    visual: Part,
    origin: Origin,
    held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Unknown,
    Lost,
    Absent,
    Visible(usize),
    Hidden(usize),
}

impl Field {
    fn visible(self) -> Option<bool> {
        match self {
            Self::Visible(_) | Self::Absent => Some(true),
            Self::Hidden(_) => Some(false),
            Self::Lost | Self::Unknown => None,
        }
    }
    fn activation(
        visual: Part,
        current: Result<&Visual, Gap>,
        require_active: bool,
    ) -> Result<(), Self> {
        match current {
            Err(gap) if gap.uncertain() => Err(Self::Unknown),
            Err(_) => Err(Self::Lost),
            Ok(v) if Part::new(visual.handle, v) != visual => Err(Self::Lost),
            Ok(v) if require_active && (v.index < 0 || v.scene == 0) => Err(Self::Unknown),
            Ok(_) => Ok(()),
        }
    }
    fn sample(w: World, ty: Id, visual: Part, require_active: bool) -> Self {
        if !valid(visual.handle) {
            return Self::Lost;
        }
        if w.size(ty) != 1 {
            return Self::Unknown;
        }
        let Some(state) = w.component_state(visual.handle, ty) else {
            return Self::Unknown;
        };
        if state == ComponentState::Expired {
            return Self::Lost;
        }
        if let Err(gap) = Self::activation(visual, publication(&w, visual.handle), require_active) {
            return gap;
        }
        let ComponentState::Present(at) = state else {
            return Self::Absent;
        };
        match unsafe { *(at as *const u8) } {
            0 => Self::Visible(at),
            1 => Self::Hidden(at),
            _ => Self::Lost,
        }
    }
}

// The address in the lease is only an identity check. All writes use a fresh
// publication from the current phase and recheck the model and expected byte.
fn change(w: World, ty: Id, visual: Part, at: usize, hide: bool) -> bool {
    let expected = if hide {
        Field::Visible(at)
    } else {
        Field::Hidden(at)
    };
    if !w.mask_available(visual.handle, ty)
        || !writable(at, 1)
        || Field::sample(w, ty, visual, hide) != expected
    {
        return false;
    }
    let byte = at as *mut u8;
    unsafe { *byte = u8::from(hide) };
    if w.mark_changed(visual.handle, ty) {
        true
    } else {
        unsafe { *byte = u8::from(!hide) };
        false
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Release {
    Wait,
    Forget,
    Clear(usize),
    Remove,
}

impl Origin {
    fn holds(self, current: Part, claimed: Part) -> bool {
        current == claimed && !matches!(self, Self::Cleared(_) | Self::Removing(_))
    }

    fn permitted_release(
        self,
        phase: bool,
        current: impl FnOnce() -> bool,
        read: impl FnOnce() -> Field,
    ) -> Release {
        if !phase {
            return Release::Wait;
        }
        if !current() {
            return Release::Forget;
        }
        self.release(read())
    }

    fn release(self, current: Field) -> Release {
        match (self, current) {
            (_, Field::Unknown) | (Self::Requested, Field::Absent) => Release::Wait,
            (Self::Requested, Field::Hidden(at)) => Release::Clear(at),
            (Self::Existing(owned) | Self::Created(owned), Field::Hidden(at)) if owned == at => {
                Release::Clear(at)
            }
            (Self::Cleared(owned), Field::Visible(at)) if owned == at => Release::Remove,
            (Self::Removing(owned), Field::Visible(at)) if owned == at => Release::Wait,
            _ => Release::Forget,
        }
    }

    fn retain(self, current: Field) -> Option<Self> {
        match (self, current) {
            (_, Field::Unknown) | (Self::Requested, Field::Absent) => Some(self),
            (Self::Requested, Field::Hidden(at)) => Some(Self::Created(at)),
            (Self::Removing(owned), Field::Visible(at)) if owned == at => Some(self),
            (Self::Existing(owned) | Self::Created(owned), Field::Hidden(at)) if owned == at => {
                Some(self)
            }
            _ => None,
        }
    }
}

impl Mask {
    pub(super) fn holds(&self, visual: Part) -> bool {
        self.origin.holds(visual, self.visual)
            && (crate::engine::session::binding_world().is_none() || self.grant.current())
    }

    fn release(&mut self, w: World, ty: Id) -> Progress {
        let action = self.origin.permitted_release(
            w.shared_edits(),
            || self.grant.current(),
            || Field::sample(w, ty, self.visual, false),
        );
        match action {
            Release::Wait => Progress::Waiting,
            Release::Forget => Progress::Expired,
            Release::Clear(at) => {
                if !change(w, ty, self.visual, at, false) {
                    return Progress::Waiting;
                }
                let remove = !matches!(self.origin, Origin::Existing(_));
                if remove {
                    self.origin = Origin::Cleared(at);
                }
                Progress::Restored { remove }
            }
            Release::Remove => {
                if let Origin::Cleared(at) = self.origin
                    && w.remove(self.visual.handle, ty)
                {
                    self.origin = Origin::Removing(at);
                }
                Progress::Waiting
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    Waiting,
    Expired,
    Restored { remove: bool },
}

impl Progress {
    fn pending(self) -> bool {
        matches!(self, Self::Waiting | Self::Restored { remove: true })
    }
}

pub(super) fn inspect(w: World, ty: Id, visual: Part, mask: Option<&Mask>) -> (Option<bool>, bool) {
    let field = Field::sample(w, ty, visual, true);
    let owner = mask.filter(|m| m.holds(visual)).map(|m| m.origin);
    observed(field, owner)
}

fn observed(field: Field, owner: Option<Origin>) -> (Option<bool>, bool) {
    let retained = owner.and_then(|origin| origin.retain(field));
    if matches!((retained, field), (Some(Origin::Requested), Field::Absent)) {
        // A queued creation has neither published its value nor stopped
        // belonging to this provider. Preserve the visible game baseline.
        return (None, true);
    }
    (field.visible(), retained.is_some())
}

impl State {
    /// A queued component creation and an unchanged mask are not direct writes.
    pub(super) fn hide(&mut self, w: World, ty: Id, r: &mut Record, child: Part) -> bool {
        if !w.shared_edits() {
            if let Some(mask) = r.masks.get_mut(&child.handle)
                && mask.visual == child
            {
                mask.held = true;
            }
            return false;
        }
        let part = child.handle;
        let previous = r
            .masks
            .remove(&part)
            .or_else(|| self.pending_masks.remove(&part))
            .filter(|mask| mask.visual == child);
        let field = Field::sample(w, ty, child, true);
        let reclaimed = previous.as_ref().is_some_and(
            |m| matches!(field, Field::Visible(at) if m.origin == Origin::Cleared(at)),
        );
        let mut grant = None;
        if let Some(mut mask) = previous {
            if !mask.grant.current() {
                return false;
            }
            if let Some(origin) = mask.origin.retain(field) {
                mask.origin = origin;
                mask.held = true;
                r.masks.insert(part, mask);
                return false;
            }
            if reclaimed {
                grant = Some(mask.grant);
            }
        }
        if !matches!(field, Field::Absent | Field::Visible(_)) {
            return false;
        }
        let Some(grant) = grant
            .or_else(|| Target::Mask(child).acquire())
            .filter(Grant::current)
        else {
            return false;
        };
        let origin = match field {
            Field::Absent
                if child
                    .resolve(&w)
                    .is_some_and(|v| v.index >= 0 && v.scene != 0) =>
            {
                let payload = w.create(part, ty);
                if payload == 0
                    || !grant.current()
                    || child
                        .resolve(&w)
                        .is_none_or(|v| v.index < 0 || v.scene == 0)
                {
                    return false;
                }
                unsafe { (payload as *mut u8).write(1) };
                Origin::Requested
            }
            Field::Visible(at) if change(w, ty, child, at, true) => {
                if reclaimed {
                    Origin::Created(at)
                } else {
                    Origin::Existing(at)
                }
            }
            _ => return false,
        };
        r.masks.insert(
            part,
            Mask {
                grant,
                visual: child,
                origin,
                held: true,
            },
        );
        !matches!(origin, Origin::Requested)
    }

    /// Return exactly the releases written in this scope. Ownership expiry,
    /// a pending removal and a deferred creation do not change a visibility byte.
    pub(super) fn unmask(&mut self, w: World, ty: Id, r: &mut Record, all: bool) -> Vec<Part> {
        let mut cleared = Vec::new();
        for (part, mut mask) in r
            .masks
            .extract_if(|_, m| all || !std::mem::take(&mut m.held))
        {
            let step = mask.release(w, ty);
            if !all && matches!(step, Progress::Restored { .. }) {
                cleared.push(mask.visual);
            }
            if step.pending() {
                self.pending_masks.insert(part, mask);
            }
        }
        cleared
    }

    pub(super) fn collect_masks(&mut self, w: World, ty: Id) {
        self.pending_masks
            .retain(|_, mask| mask.release(w, ty).pending());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detaching_blocks_new_masks_but_not_restoration_of_the_same_generation() {
        let mut v = Visual {
            scene: 5,
            resource: 9,
            ..Default::default()
        };
        let visual = Part::new(7, &v);
        assert_eq!(Field::activation(visual, Ok(&v), true), Ok(()));
        for gap in [Gap::Unknown, Gap::Loading] {
            let Err(field) = Field::activation(visual, Err(gap), false) else {
                panic!()
            };
            assert_eq!(field, Field::Unknown);
            assert_eq!(Origin::Created(9).release(field), Release::Wait);
        }
        for gap in [Gap::Expired, Gap::Absent] {
            assert_eq!(Field::activation(visual, Err(gap), false), Err(Field::Lost));
        }
        v.index = -1;
        assert_eq!(Field::activation(visual, Ok(&v), true), Err(Field::Unknown));
        assert_eq!(Field::activation(visual, Ok(&v), false), Ok(()));
        v.resource += 1;
        assert_eq!(Field::activation(visual, Ok(&v), false), Err(Field::Lost));
    }

    #[test]
    fn a_missing_phase_defers_release_but_a_revoked_lease_ends_it_without_writing() {
        for origin in [Origin::Existing(7), Origin::Created(7), Origin::Requested] {
            assert_eq!(
                origin.permitted_release(false, || panic!("no phase"), || panic!("no read")),
                Release::Wait
            );
            assert_eq!(
                origin.permitted_release(true, || false, || panic!("revoked lease")),
                Release::Forget
            );
            assert_eq!(
                origin.permitted_release(true, || true, || Field::Hidden(7)),
                Release::Clear(7)
            );
        }
        assert!(Progress::Waiting.pending());
        assert!(!Progress::Expired.pending());
        assert!(Progress::Restored { remove: true }.pending());
        assert!(!Progress::Restored { remove: false }.pending());
    }

    #[test]
    fn delayed_publication_changes_the_readback_without_changing_the_baseline() {
        let requested = Some(Origin::Requested);
        assert_eq!(observed(Field::Absent, None), (Some(true), false));
        assert_eq!(observed(Field::Absent, requested), (None, true));
        assert_eq!(observed(Field::Hidden(7), requested), (Some(false), true));
        let old = Some(Origin::Created(7));
        assert_eq!(observed(Field::Hidden(7), old), (Some(false), true));
        assert_eq!(observed(Field::Hidden(9), old), (Some(false), false));
        assert_eq!(observed(Field::Hidden(7), None), (Some(false), false));
        assert_eq!(observed(Field::Lost, old), (None, false));
        assert_eq!(observed(Field::Unknown, None), (None, false));
    }

    #[test]
    fn release_before_publication_waits_for_the_matching_field() {
        let pending = Origin::Requested;
        assert_eq!(pending.retain(Field::Absent), Some(pending));
        assert_eq!(pending.release(Field::Absent), Release::Wait);
        assert_eq!(pending.release(Field::Unknown), Release::Wait);
        assert_eq!(pending.release(Field::Hidden(3)), Release::Clear(3));
        assert_eq!(pending.retain(Field::Hidden(3)), Some(Origin::Created(3)));
        assert_eq!(
            Origin::Cleared(3).release(Field::Visible(3)),
            Release::Remove
        );
        assert_eq!(
            Origin::Cleared(3).release(Field::Hidden(3)),
            Release::Forget
        );
        assert_eq!(
            Origin::Cleared(3).release(Field::Visible(5)),
            Release::Forget
        );
        assert_eq!(pending.release(Field::Lost), Release::Forget);
        let removing = Origin::Removing(3);
        assert_eq!(removing.release(Field::Visible(3)), Release::Wait);
        assert_eq!(removing.retain(Field::Visible(3)), Some(removing));
        assert_eq!(removing.release(Field::Absent), Release::Forget);
        assert_eq!(removing.retain(Field::Absent), None);
        assert_eq!(removing.release(Field::Visible(8)), Release::Forget);
    }

    #[test]
    fn a_retiring_or_replaced_visual_is_not_a_claimed_hide() {
        let visual = Part {
            handle: 9,
            model: 4,
            ..Part::default()
        };
        let origin = Origin::Created(3);
        assert!(origin.holds(visual, visual));
        assert!(
            visual
                .successors()
                .into_iter()
                .all(|new| !origin.holds(new, visual))
        );
        assert!(!Origin::Cleared(3).holds(visual, visual));
        assert!(!Origin::Removing(3).holds(visual, visual));
    }

    #[test]
    fn an_existing_mask_can_only_restore_its_observed_publication() {
        for source in [Origin::Existing(3), Origin::Created(3)] {
            assert_eq!(source.release(Field::Hidden(3)), Release::Clear(3));
            assert_eq!(source.retain(Field::Hidden(3)), Some(source));
            for field in [
                Field::Hidden(5),
                Field::Visible(3),
                Field::Absent,
                Field::Lost,
            ] {
                assert_eq!(source.release(field), Release::Forget);
                assert_eq!(source.retain(field), None);
            }
        }
    }
}
