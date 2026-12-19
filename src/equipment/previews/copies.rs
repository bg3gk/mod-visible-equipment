//! A temporary preview owns one allocation per requested source. Native
//! publication can lag behind creation or disappear while the source remains.
use crate::engine::Transform;

pub(crate) struct Retired;
/// A missing publication is inconclusive. Only verified loss ends ownership.
pub(crate) type Placement<C> = Result<Option<C>, Retired>;

pub(crate) trait Provider<S, L, C> {
    fn create(&mut self, source: S) -> Option<L>;
    fn place(&mut self, source: S, lease: &L, last: Option<C>, pose: Transform) -> Placement<C>;
    fn retire(&mut self, source: S, lease: L);
}

struct Assignment<S, L, C> {
    source: S,
    lease: L,
    last: Option<C>,
    attached: bool,
}
pub(crate) struct CopySlot<S, L, C> {
    active: Option<Assignment<S, L, C>>,
}
impl<S, L, C> Default for CopySlot<S, L, C> {
    fn default() -> Self {
        Self { active: None }
    }
}
impl<S: Copy + Eq, L, C: Copy> CopySlot<S, L, C> {
    pub fn observed(&self) -> Option<(S, &L, C)> {
        let a = self.active.as_ref()?;
        a.attached.then_some((a.source, &a.lease, a.last?))
    }
    pub fn take(&mut self) -> Option<(S, L)> {
        self.active.take().map(|a| (a.source, a.lease))
    }
    pub fn update(
        &mut self,
        request: Option<(S, Transform)>,
        provider: &mut impl Provider<S, L, C>,
    ) {
        if self
            .active
            .as_ref()
            .is_some_and(|a| request.is_none_or(|(key, _)| key != a.source))
            && let Some((source, lease)) = self.take()
        {
            provider.retire(source, lease);
        }
        let Some((source, pose)) = request else {
            return;
        };
        let current = match self.active.as_mut() {
            Some(current) => current,
            None => {
                let Some(lease) = provider.create(source) else {
                    return;
                };
                self.active.insert(Assignment {
                    source,
                    lease,
                    last: None,
                    attached: false,
                })
            }
        };
        // Withdrawal starts before the native callback. Only a matching,
        // attached publication can restore the observation.
        current.attached = false;
        match provider.place(source, &current.lease, current.last, pose) {
            Ok(Some(child)) => {
                current.last = Some(child);
                current.attached = true;
            }
            // Remember the previous claim for checked fade withdrawal only.
            Ok(None) => {}
            Err(Retired) => {
                if let Some((source, lease)) = self.take() {
                    provider.retire(source, lease);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Mock {
        next: u32,
        active: Option<(u8, u32)>,
        retired: Vec<u32>,
        child: Option<u8>,
        previous: Option<u8>,
        lost: bool,
    }
    struct Lease(u32);
    impl Provider<u8, Lease, u8> for Mock {
        fn create(&mut self, key: u8) -> Option<Lease> {
            assert!(self.active.is_none());
            self.next += 1;
            self.active = Some((key, self.next));
            Some(Lease(self.next))
        }
        fn place(
            &mut self,
            key: u8,
            lease: &Lease,
            previous: Option<u8>,
            _: Transform,
        ) -> Placement<u8> {
            self.previous = previous;
            assert_eq!(self.active, Some((key, lease.0)));
            if self.lost {
                Err(Retired)
            } else {
                Ok(self.child)
            }
        }
        fn retire(&mut self, key: u8, lease: Lease) {
            assert_eq!(self.active.take(), Some((key, lease.0)));
            self.retired.push(lease.0);
        }
    }
    #[test]
    fn gaps_and_camera_motion_keep_one_allocation_without_a_stale_observation() {
        let mut slot = CopySlot::default();
        let mut provider = Mock::default();
        let mut pose = Transform::default();
        let mut last = None;
        for child in [None, Some(2), None, Some(2), Some(4)] {
            provider.child = child;
            for _ in 0..32 {
                pose.position.y += 0.01;
                slot.update(Some((5, pose)), &mut provider);
                assert_eq!(provider.previous, last);
                last = child.or(last);
                assert_eq!(
                    slot.observed().map(|(_, lease, id)| (lease.0, id)),
                    child.map(|id| (1, id))
                );
            }
        }
        assert_eq!(provider.next, 1);
        slot.update(None, &mut provider);
        slot.update(None, &mut provider);
        assert!(slot.observed().is_none());
        assert_eq!(provider.retired, [1]);
    }
    #[test]
    fn changing_source_retires_before_creation_and_loss_never_retries_in_the_same_pass() {
        let mut slot = CopySlot::default();
        let mut provider = Mock::default();
        slot.update(Some((1, Transform::default())), &mut provider);
        provider.child = Some(7);
        slot.update(Some((2, Transform::default())), &mut provider);
        assert_eq!(provider.retired, [1]);
        assert_eq!(slot.observed().unwrap().0, 2);
        provider.lost = true;
        slot.update(Some((2, Transform::default())), &mut provider);
        assert!(slot.observed().is_none());
        assert_eq!(provider.retired, [1, 2]);
        assert_eq!(provider.next, 2);
        assert!(slot.take().is_none());
    }
}
